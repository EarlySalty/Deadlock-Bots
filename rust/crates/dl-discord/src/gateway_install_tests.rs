use std::sync::{Arc, Mutex};

use dl_central_db::{test_pool, TestDb};
use dl_guild_settings::installs::{Install, InstallService};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::{Handler, Installs};
use crate::adapter::DiscordAdapter;
use crate::core_user_sync::CoreUserSync;
use crate::dispatcher::Dispatcher;
use crate::guild_gate::GuildGate;
use crate::interactions::InteractionRouter;
use crate::invite_tracker::InviteTracker;

const HOME: u64 = crate::community::GUILD;
const SERVER: u64 = 111;
const NEW: u64 = 222;

#[derive(Default)]
struct Discord {
    list: Option<(u16, Value)>,
    guild: Option<(u16, Value)>,
    requests: Vec<String>,
}

fn known_guild(id: u64) -> (u16, Value) {
    let mut guild = serde_json::to_value(serenity::all::Guild::default()).expect("guild json");
    guild["id"] = json!(id.to_string());
    (200, guild)
}

fn refusal(status: u16, code: u32) -> (u16, Value) {
    (status, json!({"code": code, "message": "refused"}))
}

fn server_list(ids: &[u64]) -> (u16, Value) {
    let guilds: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "id": id.to_string(),
                "name": "server",
                "icon": null,
                "owner": false,
                "permissions": "0",
                "features": [],
            })
        })
        .collect();
    (200, Value::Array(guilds))
}

async fn serve(listener: TcpListener, discord: Arc<Mutex<Discord>>) {
    loop {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
        }
        let text = String::from_utf8_lossy(&request);
        let target = text
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let (status, body) = {
            let mut discord = discord.lock().expect("fixture");
            discord.requests.push(target.clone());
            let answer = if target.contains("/users/@me/guilds") {
                discord.list.clone()
            } else {
                discord.guild.clone()
            };
            answer.unwrap_or((500, json!({"code": 0, "message": "down"})))
        };
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
    }
}

struct Fixture {
    db: TestDb,
    adapter: Arc<DiscordAdapter>,
    service: InstallService,
    installs: Arc<Installs>,
    discord: Arc<Mutex<Discord>>,
}

impl Fixture {
    async fn new() -> Self {
        let db = test_pool().await.expect("test database");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let adapter = DiscordAdapter::local_simulator(listener.local_addr().expect("address"));
        let discord = Arc::new(Mutex::new(Discord::default()));
        tokio::spawn(serve(listener, discord.clone()));
        Self {
            adapter: adapter.clone(),
            service: InstallService::new(db.clone()),
            installs: Installs::new(adapter, db.clone()),
            db,
            discord,
        }
    }

    fn answers(&self, list: Option<(u16, Value)>, guild: Option<(u16, Value)>) {
        let mut discord = self.discord.lock().expect("fixture");
        discord.list = list;
        discord.guild = guild;
    }

    async fn row(&self, guild: u64) -> Option<Install> {
        self.service
            .load(i64::try_from(guild).expect("id"))
            .await
            .expect("load")
    }

    async fn state(&self, guild: u64) -> Option<(String, bool)> {
        self.row(guild)
            .await
            .map(|row| (row.status, row.unavailable_since.is_some()))
    }
}

fn state(status: &str, unavailable: bool) -> Option<(String, bool)> {
    Some((status.to_owned(), unavailable))
}

#[tokio::test]
async fn an_uncertain_answer_never_counts_as_gone() {
    let fixture = Fixture::new().await;
    fixture.installs.present(SERVER, Some(5)).await;
    assert_eq!(
        fixture.row(SERVER).await.and_then(|row| row.owner_id),
        Some(5)
    );
    for answer in [
        None,
        Some(refusal(401, 0)),
        Some(refusal(404, 0)),
        Some(refusal(429, 0)),
        Some(refusal(503, 10004)),
        Some((200, json!("unexpected"))),
    ] {
        fixture.answers(None, answer);
        fixture.installs.left(SERVER).await;
        assert_eq!(fixture.state(SERVER).await, state("pending_setup", true));
        fixture.installs.present(SERVER, None).await;
        assert_eq!(fixture.state(SERVER).await, state("pending_setup", false));
    }
    fixture.answers(None, Some(known_guild(SERVER)));
    fixture.installs.left(SERVER).await;
    assert_eq!(fixture.state(SERVER).await, state("pending_setup", false));
}

#[tokio::test]
async fn a_confirmed_removal_is_stored_and_a_rejoin_restores_the_server() {
    let fixture = Fixture::new().await;
    for gone in [refusal(404, 10004), refusal(403, 50001)] {
        fixture.installs.present(SERVER, None).await;
        assert_eq!(fixture.state(SERVER).await, state("pending_setup", false));
        fixture.answers(None, Some(gone));
        fixture.installs.left(SERVER).await;
        assert_eq!(fixture.state(SERVER).await, state("removed", false));
    }
}

#[tokio::test]
async fn home_is_never_touched() {
    let fixture = Fixture::new().await;
    let before = fixture.row(HOME).await;
    fixture.answers(None, Some(refusal(404, 10004)));
    fixture.installs.left(HOME).await;
    fixture.installs.unavailable(HOME).await;
    fixture.installs.present(HOME, Some(5)).await;
    assert_eq!(fixture.row(HOME).await, before);
    assert!(fixture.discord.lock().expect("fixture").requests.is_empty());
}

#[tokio::test]
async fn the_reconcile_needs_a_complete_list_and_confirms_every_absence() {
    let fixture = Fixture::new().await;
    fixture.installs.present(SERVER, None).await;
    let home = fixture.row(HOME).await;
    for list in [None, Some(server_list(&[]))] {
        fixture.answers(list, Some(refusal(404, 10004)));
        fixture.installs.reconcile().await;
        assert_eq!(fixture.state(SERVER).await, state("pending_setup", false));
    }

    fixture.answers(Some(server_list(&[HOME, NEW])), None);
    fixture.installs.reconcile().await;
    assert_eq!(fixture.state(SERVER).await, state("pending_setup", true));
    assert_eq!(fixture.state(NEW).await, state("pending_setup", false));

    fixture.answers(Some(server_list(&[HOME, SERVER, NEW])), None);
    fixture.installs.reconcile().await;
    assert_eq!(fixture.state(SERVER).await, state("pending_setup", false));

    fixture.answers(Some(server_list(&[HOME, NEW])), Some(refusal(404, 10004)));
    fixture.installs.reconcile().await;
    assert_eq!(fixture.state(SERVER).await, state("removed", false));
    assert_eq!(fixture.row(HOME).await, home);

    fixture.answers(Some(server_list(&[HOME, SERVER, NEW])), None);
    fixture.installs.reconcile().await;
    assert_eq!(fixture.state(SERVER).await, state("pending_setup", false));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM core.guild_installs")
        .fetch_one(&*fixture.db)
        .await
        .expect("count");
    assert_eq!(rows, 3);
}

fn handler(fixture: &Fixture, invite_tracker: Arc<InviteTracker>) -> Handler {
    Handler {
        installs: fixture.installs.clone(),
        adapter: fixture.adapter.clone(),
        dispatcher: Arc::new(Dispatcher::gated(GuildGate::testing(
            HOME,
            &[(SERVER, &[])],
        ))),
        router: Arc::new(InteractionRouter::new()),
        invite_tracker,
        core_user_sync: Arc::new(CoreUserSync::new(fixture.db.clone())),
        reaction_roles: None,
        presence_status: "fixture".into(),
        recording_readiness: Default::default(),
        recording_guild_id: HOME,
    }
}

#[tokio::test]
async fn a_lost_server_only_drops_its_own_invite_baseline() {
    let fixture = Fixture::new().await;
    let health = fixture.adapter.invite_snapshot_health();
    let tracker = Arc::new(InviteTracker::with_health(
        fixture.db.clone(),
        health.clone(),
    ));
    let handler = handler(&fixture, tracker.clone());
    for (gone, kept, unavailable) in [
        (SERVER, HOME, true),
        (SERVER, HOME, false),
        (HOME, SERVER, true),
    ] {
        fixture.answers(None, Some((200, json!([]))));
        for guild in [HOME, SERVER] {
            assert!(tracker
                .prime(&fixture.adapter.http, guild)
                .await
                .expect("prime"));
        }
        fixture.answers(None, Some(refusal(404, 10004)));
        let guild = serde_json::from_value(json!({
            "id": gone.to_string(),
            "unavailable": unavailable,
        }))
        .expect("guild");
        handler.guild_gone(guild).await;
        assert!(!health.is_current(gone).await);
        assert!(health.is_current(kept).await);
    }
}
