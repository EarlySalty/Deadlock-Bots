use std::{future::Future, sync::Arc, time::Duration};

use anyhow::Context;
use chrono::{DateTime, TimeDelta, Utc};
use dl_core::bot_config::GatewayWatchdogConfig;
use tokio::time::{Instant, MissedTickBehavior};

use super::{
    mail::{outage_message, recovery_message, Mail},
    probe::HeartbeatProbe,
    store::{Outage, OutageStore},
};

#[async_trait::async_trait]
pub trait Mailer: Send + Sync {
    async fn send(&self, mail: Mail) -> anyhow::Result<()>;
}

struct WatchedClient<P> {
    probe: Arc<P>,
    last_heartbeat: Option<Duration>,
    last_progress: Option<Instant>,
}

pub struct Watchdog<P, S, M> {
    config: GatewayWatchdogConfig,
    clients: Vec<WatchedClient<P>>,
    store: S,
    mailer: M,
    started: Instant,
    started_at: DateTime<Utc>,
    outage: Option<Outage>,
    persisted: Option<Option<Outage>>,
    last_mail_attempt: Option<Instant>,
}

impl<P: HeartbeatProbe, S: OutageStore, M: Mailer> Watchdog<P, S, M> {
    pub fn new(config: GatewayWatchdogConfig, probes: Vec<Arc<P>>, store: S, mailer: M) -> Self {
        Self::starting_at(config, probes, store, mailer, Utc::now())
    }

    fn starting_at(
        config: GatewayWatchdogConfig,
        probes: Vec<Arc<P>>,
        store: S,
        mailer: M,
        started_at: DateTime<Utc>,
    ) -> Self {
        let started = Instant::now();
        let clients = probes
            .into_iter()
            .map(|probe| WatchedClient {
                probe,
                last_heartbeat: None,
                last_progress: None,
            })
            .collect();
        Self {
            config,
            clients,
            store,
            mailer,
            started,
            started_at,
            outage: None,
            persisted: None,
            last_mail_attempt: None,
        }
    }

    pub async fn run_until_restart_is_due(mut self) {
        let mut timer =
            tokio::time::interval(Duration::from_secs(self.config.check_interval_seconds));
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            timer.tick().await;
            if self.check().await {
                return;
            }
        }
    }

    async fn check(&mut self) -> bool {
        self.sample_clients().await;
        let unhealthy_since = self.unhealthy_since();
        if unhealthy_since.is_some_and(|since| {
            since.elapsed() >= Duration::from_secs(self.config.restart_after_seconds)
        }) {
            return true;
        }
        self.load_previous_outage().await;
        self.track_outage(unhealthy_since);
        self.persist().await;
        self.notify().await;
        self.persist().await;
        false
    }

    async fn sample_clients(&mut self) {
        let limit = Duration::from_secs(self.config.probe_timeout_seconds);
        for client in &mut self.clients {
            let heartbeat = tokio::time::timeout(limit, client.probe.heartbeat())
                .await
                .ok()
                .flatten();
            if heartbeat.is_some() && heartbeat != client.last_heartbeat {
                client.last_progress = Some(Instant::now());
                client.last_heartbeat = heartbeat;
            }
        }
    }

    fn unhealthy_since(&self) -> Option<Instant> {
        let stale_after = Duration::from_secs(self.config.heartbeat_stale_seconds);
        self.clients
            .iter()
            .filter_map(|client| match client.last_progress {
                Some(progress) if progress.elapsed() < stale_after => None,
                Some(progress) => Some((progress, client.probe.name())),
                None => Some((self.started, client.probe.name())),
            })
            .min_by_key(|(since, _)| *since)
            .map(|(since, client)| {
                tracing::debug!(client, "Gateway-Watchdog: kein frischer Heartbeat");
                since
            })
    }

    fn wall_clock(&self, instant: Instant) -> DateTime<Utc> {
        self.started_at + instant.duration_since(self.started)
    }

    fn store_timeout(&self) -> Duration {
        Duration::from_secs(self.config.store_timeout_seconds)
    }

    async fn load_previous_outage(&mut self) {
        if self.persisted.is_some() {
            return;
        }
        match bounded(self.store_timeout(), self.store.load()).await {
            Ok(previous) => {
                if let Some(previous) = previous.clone().filter(|outage| self.continues(outage)) {
                    self.resume(previous);
                }
                self.persisted = Some(previous);
            }
            Err(error) => {
                tracing::warn!(%error, "Gateway-Watchdog: gespeicherte Störung nicht lesbar");
            }
        }
    }

    fn continues(&self, previous: &Outage) -> bool {
        let gap = self.started_at - previous.observed_at;
        previous.alerted_at.is_some() || gap <= seconds(self.config.heartbeat_stale_seconds)
    }

    fn resume(&mut self, previous: Outage) {
        self.outage = Some(match self.outage.take() {
            Some(current) => Outage {
                since: previous.since.min(current.since),
                alerted_at: previous.alerted_at.or(current.alerted_at),
                ..current
            },
            None => previous,
        });
    }

    fn track_outage(&mut self, unhealthy_since: Option<Instant>) {
        let now = self.wall_clock(Instant::now());
        self.outage = match (unhealthy_since, self.outage.take()) {
            (Some(_), Some(outage)) => Some(Outage {
                observed_at: now,
                recovered_at: None,
                ..outage
            }),
            (Some(since), None) => Some(Outage {
                since: self.wall_clock(since),
                observed_at: now,
                alerted_at: None,
                recovered_at: None,
            }),
            (None, Some(outage)) if outage.alerted_at.is_some() => Some(Outage {
                recovered_at: outage.recovered_at.or(Some(now)),
                ..outage
            }),
            (None, _) => None,
        };
    }

    async fn persist(&mut self) {
        if self
            .persisted
            .as_ref()
            .is_none_or(|saved| *saved == self.outage)
        {
            return;
        }
        match bounded(self.store_timeout(), self.store.save(self.outage.as_ref())).await {
            Ok(()) => self.persisted = Some(self.outage.clone()),
            Err(error) => {
                tracing::warn!(%error, "Gateway-Watchdog: Störung nicht gespeichert");
            }
        }
    }

    async fn notify(&mut self) {
        let retry_after = Duration::from_secs(self.config.mail_retry_seconds);
        if self
            .last_mail_attempt
            .is_some_and(|attempt| attempt.elapsed() < retry_after)
        {
            return;
        }
        let Some(mail) = self.due_mail() else {
            return;
        };
        self.last_mail_attempt = Some(Instant::now());
        let limit = Duration::from_secs(self.config.mail_timeout_seconds);
        match bounded(limit, self.mailer.send(mail)).await {
            Ok(()) => self.mail_delivered(),
            Err(error) => {
                tracing::error!(
                    error = format!("{error:#}"),
                    "Gateway-Watchdog: Mail nicht gesendet, neuer Versuch folgt"
                );
            }
        }
    }

    fn due_mail(&self) -> Option<Mail> {
        let outage = self.outage.as_ref()?;
        if let Some(recovered_at) = outage.recovered_at {
            let duration = (recovered_at - outage.since).num_seconds();
            return Some(recovery_message(u64::try_from(duration).unwrap_or(0)));
        }
        let lasted = self.wall_clock(Instant::now()) - outage.since;
        let due = outage.alerted_at.is_none() && lasted >= seconds(self.config.alert_after_seconds);
        due.then(|| {
            outage_message(
                u64::try_from(lasted.num_seconds()).unwrap_or(0),
                self.config.restart_after_seconds,
            )
        })
    }

    fn mail_delivered(&mut self) {
        self.last_mail_attempt = None;
        let now = self.wall_clock(Instant::now());
        self.outage = self
            .outage
            .take()
            .filter(|outage| outage.recovered_at.is_none())
            .map(|outage| Outage {
                alerted_at: Some(now),
                ..outage
            });
        tracing::warn!(
            outage_open = self.outage.is_some(),
            "Gateway-Watchdog: Mail an die Entwickler gesendet"
        );
    }
}

fn seconds(value: u64) -> TimeDelta {
    TimeDelta::seconds(i64::try_from(value).unwrap_or(i64::MAX / 1_000))
}

async fn bounded<T>(
    limit: Duration,
    operation: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(limit, operation)
        .await
        .context("Zeitlimit überschritten")?
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    };

    use super::*;

    #[derive(Default)]
    struct FakeClient {
        frozen: AtomicBool,
        ever_connected: AtomicBool,
        heartbeat: Mutex<Duration>,
    }

    impl FakeClient {
        fn new(connected: bool) -> Arc<Self> {
            let client = Self::default();
            client.set_healthy(connected);
            Arc::new(client)
        }

        fn set_healthy(&self, healthy: bool) {
            self.frozen.store(!healthy, Ordering::SeqCst);
            self.ever_connected.fetch_or(healthy, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl HeartbeatProbe for FakeClient {
        fn name(&self) -> &'static str {
            "fake"
        }

        async fn heartbeat(&self) -> Option<Duration> {
            let mut heartbeat = self.heartbeat.lock().expect("heartbeat");
            if !self.frozen.load(Ordering::SeqCst) {
                *heartbeat += Duration::from_nanos(1);
            }
            self.ever_connected
                .load(Ordering::SeqCst)
                .then_some(*heartbeat)
        }
    }

    #[derive(Clone)]
    struct World {
        saved: Arc<Mutex<Option<Outage>>>,
        sent: Arc<Mutex<Vec<(u64, String)>>>,
        mail_broken: Arc<AtomicBool>,
        store_hangs: Arc<AtomicBool>,
        epoch: Instant,
    }

    impl World {
        fn new() -> Self {
            Self {
                saved: Arc::default(),
                sent: Arc::default(),
                mail_broken: Arc::default(),
                store_hangs: Arc::default(),
                epoch: Instant::now(),
            }
        }

        fn start(&self, clients: [&Arc<FakeClient>; 2]) -> tokio::task::JoinHandle<()> {
            let started_at = DateTime::from_timestamp(1_790_000_000, 0).expect("timestamp")
                + self.epoch.elapsed();
            let watchdog = Watchdog::starting_at(
                GatewayWatchdogConfig::default(),
                clients.map(Arc::clone).to_vec(),
                self.clone(),
                self.clone(),
                started_at,
            );
            tokio::spawn(watchdog.run_until_restart_is_due())
        }

        fn mails(&self) -> Vec<(u64, String)> {
            self.sent.lock().expect("mails").clone()
        }

        fn texts(&self) -> Vec<String> {
            self.mails().into_iter().map(|(_, text)| text).collect()
        }
    }

    #[async_trait::async_trait]
    impl OutageStore for World {
        async fn load(&self) -> anyhow::Result<Option<Outage>> {
            if self.store_hangs.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            Ok(self.saved.lock().expect("store").clone())
        }

        async fn save(&self, outage: Option<&Outage>) -> anyhow::Result<()> {
            if self.store_hangs.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            *self.saved.lock().expect("store") = outage.cloned();
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl Mailer for World {
        async fn send(&self, mail: Mail) -> anyhow::Result<()> {
            anyhow::ensure!(!self.mail_broken.load(Ordering::SeqCst), "broken");
            let text = if mail.subject.contains("behoben") {
                mail.body
            } else {
                mail.subject
            };
            let at = self.epoch.elapsed().as_secs();
            self.sent.lock().expect("mails").push((at, text));
            Ok(())
        }
    }

    const ALERT: &str = "Deadlock-Bot: keine Verbindung zu Discord";

    fn recovered_after(minutes: u64) -> String {
        recovery_message(minutes * 60).body
    }

    async fn pass(seconds: u64) {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn healthy_clients_send_nothing_and_never_restart() {
        let world = World::new();
        let client = FakeClient::new(true);
        let run = world.start([&client, &client]);
        pass(90_000).await;
        assert!(!run.is_finished());
        assert!(world.mails().is_empty());
        assert_eq!(*world.saved.lock().expect("store"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn never_ready_alerts_after_ten_and_restarts_after_sixty_minutes() {
        let world = World::new();
        let healthy = FakeClient::new(true);
        let dead = FakeClient::new(false);
        let run = world.start([&healthy, &dead]);
        pass(595).await;
        assert!(world.mails().is_empty());
        pass(10).await;
        assert_eq!(world.mails(), [(600, ALERT.to_owned())]);
        pass(2_980).await;
        assert!(!run.is_finished());
        pass(20).await;
        assert!(run.is_finished());
        assert_eq!(world.mails().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn frozen_connected_stage_counts_from_the_last_heartbeat() {
        let world = World::new();
        let main = FakeClient::new(true);
        let worker = FakeClient::new(true);
        let _run = world.start([&main, &worker]);
        pass(7_200).await;
        main.set_healthy(false);
        pass(620).await;
        assert_eq!(world.texts(), [ALERT]);
        let sent_after = world.mails()[0].0 - 7_200;
        assert!((585..=615).contains(&sent_after), "{sent_after}");
    }

    #[tokio::test(start_paused = true)]
    async fn one_alert_and_one_recovery_across_restarts() {
        let world = World::new();
        let client = FakeClient::new(false);
        for _ in 0..3 {
            world
                .start([&client, &client])
                .await
                .expect("restart is due");
            pass(45).await;
        }
        assert_eq!(world.texts(), [ALERT]);
        let _run = world.start([&client, &client]);
        pass(60).await;
        client.set_healthy(true);
        pass(600).await;
        assert_eq!(world.texts(), [ALERT.to_owned(), recovered_after(183)]);
        assert_eq!(*world.saved.lock().expect("store"), None);
        client.set_healthy(false);
        pass(660).await;
        assert_eq!(world.texts().len(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn crash_loop_shorter_than_the_threshold_still_alerts_once() {
        let world = World::new();
        let client = FakeClient::new(false);
        for _ in 0..20 {
            let run = world.start([&client, &client]);
            pass(20).await;
            run.abort();
            pass(30).await;
        }
        assert_eq!(world.texts(), [ALERT]);
    }

    #[tokio::test(start_paused = true)]
    async fn planned_stop_during_startup_does_not_count_as_outage() {
        let world = World::new();
        let client = FakeClient::new(false);
        let run = world.start([&client, &client]);
        pass(20).await;
        run.abort();
        pass(7_200).await;
        let _run = world.start([&client, &client]);
        pass(300).await;
        client.set_healthy(true);
        pass(3_600).await;
        assert!(world.mails().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn failed_mail_is_retried_until_it_is_delivered() {
        let world = World::new();
        world.mail_broken.store(true, Ordering::SeqCst);
        let client = FakeClient::new(false);
        let _run = world.start([&client, &client]);
        pass(900).await;
        assert!(world.mails().is_empty());
        world.mail_broken.store(false, Ordering::SeqCst);
        pass(75).await;
        assert_eq!(world.texts(), [ALERT]);
        world.mail_broken.store(true, Ordering::SeqCst);
        client.set_healthy(true);
        pass(300).await;
        world.mail_broken.store(false, Ordering::SeqCst);
        pass(75).await;
        assert_eq!(world.texts(), [ALERT.to_owned(), recovered_after(16)]);
    }

    #[tokio::test(start_paused = true)]
    async fn short_outage_stays_silent() {
        let world = World::new();
        let client = FakeClient::new(true);
        let _run = world.start([&client, &client]);
        pass(1_000).await;
        client.set_healthy(false);
        pass(540).await;
        client.set_healthy(true);
        pass(3_600).await;
        assert!(world.mails().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn hanging_store_blocks_neither_mail_nor_restart() {
        let world = World::new();
        world.store_hangs.store(true, Ordering::SeqCst);
        let client = FakeClient::new(false);
        let run = world.start([&client, &client]);
        pass(660).await;
        assert_eq!(world.texts(), [ALERT]);
        pass(3_000).await;
        assert!(run.is_finished());
        assert_eq!(world.texts(), [ALERT]);
    }
}
