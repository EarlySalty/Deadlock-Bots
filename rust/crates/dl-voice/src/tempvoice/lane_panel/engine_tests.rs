mod lane_panel_service {
    use super::*;
    use crate::tempvoice::interface::{TempVoiceInterfacePort, TempVoicePanelMessage};
    use crate::tempvoice::lane_panel::service::{LanePanels, NewLane, PostOutcome};
    use serde_json::{Map, Value};

    const LANE: u64 = 5000;
    const OWNER: u64 = 100;

    #[derive(Default)]
    struct PanelPort {
        posts: StdMutex<Vec<(u64, Map<String, Value>)>>,
        edits: StdMutex<Vec<String>>,
        edit_error: StdMutex<Option<String>>,
        hold_next_edit: AtomicBool,
        edit_started: tokio::sync::Notify,
        release_edit: tokio::sync::Notify,
        failing_posts: std::sync::atomic::AtomicU32,
        history: StdMutex<Vec<TempVoicePanelMessage>>,
    }

    impl PanelPort {
        fn posts(&self) -> usize {
            self.posts.lock().expect("lock").len()
        }

        fn edits(&self) -> Vec<String> {
            self.edits.lock().expect("lock").clone()
        }
    }

    #[async_trait::async_trait]
    impl TempVoiceInterfacePort for PanelPort {
        async fn post_rich(
            &self,
            channel_id: u64,
            body: Map<String, Value>,
        ) -> Result<u64, String> {
            let mut posts = self.posts.lock().expect("lock");
            posts.push((channel_id, body));
            if self.failing_posts.load(Ordering::SeqCst) > 0 {
                self.failing_posts.fetch_sub(1, Ordering::SeqCst);
                return Err("Discord antwortet nicht".to_string());
            }
            Ok(9000 + posts.len() as u64)
        }

        async fn edit_rich(
            &self,
            _channel_id: u64,
            _message_id: u64,
            body: Map<String, Value>,
        ) -> Result<(), String> {
            if self.hold_next_edit.swap(false, Ordering::SeqCst) {
                self.edit_started.notify_one();
                self.release_edit.notified().await;
            }
            if let Some(err) = self.edit_error.lock().expect("lock").clone() {
                return Err(err);
            }
            self.edits
                .lock()
                .expect("lock")
                .push(serde_json::to_string(&body).expect("json"));
            Ok(())
        }

        async fn recent_bot_messages(
            &self,
            _channel_id: u64,
            _limit: u8,
        ) -> Result<Vec<TempVoicePanelMessage>, String> {
            Ok(self.history.lock().expect("lock").clone())
        }

        async fn member_can_manage_guild(&self, _guild_id: u64, _user_id: u64) -> bool {
            false
        }
    }

    fn members(port: &MockPort, lane: u64, users: &[u64]) {
        port.members
            .lock()
            .expect("lock")
            .insert(lane, users.to_vec());
    }

    async fn lane_setup(
        category_id: u64,
    ) -> (
        dl_central_db::TestDb,
        Arc<TempVoiceEngine>,
        Arc<MockPort>,
        Arc<PanelPort>,
        Arc<LanePanels>,
    ) {
        let (db, engine, port, _staging) = setup().await;
        engine
            .store
            .upsert_lane(LaneRecord {
                channel_id: LANE,
                guild_id: 1,
                owner_id: OWNER,
                initial_owner_id: Some(OWNER),
                base_name: "Chill Lane 1".to_string(),
                category_id,
                source_staging_id: Some(CASUAL_STAGING),
            })
            .await
            .expect("lane");
        engine.rehydrate().await;
        port.categories
            .lock()
            .expect("lock")
            .insert(LANE, category_id);
        port.names
            .lock()
            .expect("lock")
            .insert(LANE, "Chill Lane 1".to_string());
        members(&port, LANE, &[OWNER, 101]);
        let panel_port = Arc::new(PanelPort::default());
        let panels = LanePanels::new(engine.clone(), panel_port.clone(), Some(900));
        (db, engine, port, panel_port, panels)
    }

    async fn rows(engine: &TempVoiceEngine) -> usize {
        engine
            .store
            .lane_interface_messages()
            .await
            .expect("rows")
            .len()
    }

    async fn queue(panels: &LanePanels) {
        panels
            .queue_new_lane(NewLane {
                guild_id: 1,
                lane_id: LANE,
            })
            .await;
        panels.sync().await;
    }

    #[tokio::test]
    async fn a_lane_gets_one_post_and_is_edited_only_on_visible_changes() {
        let (_db, engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;

        queue(&panels).await;
        queue(&panels).await;
        assert_eq!(panel_port.posts(), 1);
        assert_eq!(rows(&engine).await, 1);
        assert!(panel_port.edits().is_empty());

        members(&port, LANE, &[OWNER, 101, 102]);
        panels.sync().await;
        panels.sync().await;
        let edits = panel_port.edits();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].contains("3 von 6"));
        assert_eq!(
            panels.show_my_lane(1, LANE).await,
            PostOutcome::Existing(9001)
        );
        assert_eq!(panel_port.posts(), 1);
    }

    #[tokio::test]
    async fn a_failed_edit_is_repeated_when_the_content_returns_to_the_old_state() {
        let (_db, _engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        queue(&panels).await;

        *panel_port.edit_error.lock().expect("lock") = Some("HTTP 500".to_string());
        members(&port, LANE, &[OWNER, 101, 102]);
        panels.sync().await;
        *panel_port.edit_error.lock().expect("lock") = None;
        members(&port, LANE, &[OWNER, 101]);
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        tokio::time::resume();
        panels.sync().await;

        assert_eq!(panel_port.edits().len(), 1);
    }

    #[tokio::test]
    async fn a_missing_message_drops_the_row_without_a_new_post() {
        let (_db, engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        queue(&panels).await;

        *panel_port.edit_error.lock().expect("lock") = Some("10008 Unknown Message".to_string());
        members(&port, LANE, &[OWNER]);
        panels.sync().await;
        panels.sync().await;

        assert_eq!(rows(&engine).await, 0);
        assert_eq!(panel_port.posts(), 1);
    }

    #[tokio::test]
    async fn a_waiting_lane_survives_a_failed_restore() {
        let (_db, engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        let rename = |from: &str, to: &str| format!("ALTER TABLE voice.{from} RENAME TO {to}");
        sqlx::query(&rename("tempvoice_interface", "tempvoice_interface_away"))
            .execute(&engine.store.pool)
            .await
            .expect("hide table");
        members(&port, LANE, &[OWNER]);
        queue(&panels).await;

        panels.sync().await;
        assert_eq!(panel_port.posts(), 0);

        sqlx::query(&rename("tempvoice_interface_away", "tempvoice_interface"))
            .execute(&engine.store.pool)
            .await
            .expect("restore table");
        panels.sync().await;

        assert_eq!(panel_port.posts(), 1);
    }

    #[tokio::test]
    async fn a_slow_edit_never_overwrites_a_newer_state() {
        let (_db, _engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        queue(&panels).await;

        panel_port.hold_next_edit.store(true, Ordering::SeqCst);
        members(&port, LANE, &[OWNER]);
        let slow = tokio::spawn({
            let panels = panels.clone();
            async move { panels.sync().await }
        });
        panel_port.edit_started.notified().await;
        members(&port, LANE, &[OWNER, 101, 102]);
        let fresh = tokio::spawn({
            let panels = panels.clone();
            async move { panels.sync().await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        panel_port.release_edit.notify_one();
        slow.await.expect("slow");
        fresh.await.expect("fresh");

        let edits = panel_port.edits();
        assert_eq!(edits.len(), 2);
        assert!(edits[1].contains("3 von 6"));
    }

    fn custom_ids(value: &Value, found: &mut Vec<String>) {
        if let Some(custom_id) = value["custom_id"].as_str() {
            found.push(custom_id.to_string());
        }
        match value {
            Value::Array(items) => items.iter().for_each(|item| custom_ids(item, found)),
            Value::Object(entries) => entries.values().for_each(|item| custom_ids(item, found)),
            _ => {}
        }
    }

    #[tokio::test]
    async fn a_failed_post_is_retried_until_the_lane_has_its_panel() {
        let (_db, engine, _port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        panel_port.failing_posts.store(1, Ordering::SeqCst);

        queue(&panels).await;
        assert_eq!(rows(&engine).await, 0);
        panels.sync().await;
        panels.sync().await;

        assert_eq!(panel_port.posts(), 2);
        assert_eq!(rows(&engine).await, 1);
    }

    #[tokio::test]
    async fn retrying_a_post_stops_after_three_attempts() {
        let (_db, engine, _port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        panel_port.failing_posts.store(10, Ordering::SeqCst);

        queue(&panels).await;
        for _ in 0..5 {
            panels.sync().await;
        }

        assert_eq!(panel_port.posts(), 3);
        assert_eq!(rows(&engine).await, 0);
    }

    #[tokio::test]
    async fn a_post_discord_accepted_after_the_timeout_is_adopted_not_repeated() {
        let (_db, engine, _port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        panel_port.failing_posts.store(1, Ordering::SeqCst);
        queue(&panels).await;
        let mut ids = Vec::new();
        custom_ids(
            &Value::Object(panel_port.posts.lock().expect("lock")[0].1.clone()),
            &mut ids,
        );
        panel_port
            .history
            .lock()
            .expect("lock")
            .push(TempVoicePanelMessage {
                message_id: 7777,
                has_embeds: false,
                has_components: true,
                embed_titles: Vec::new(),
                custom_ids: ids,
            });

        panels.sync().await;

        assert_eq!(panel_port.posts(), 1);
        assert_eq!(rows(&engine).await, 1);
        assert_eq!(
            panels.show_my_lane(1, LANE).await,
            PostOutcome::Existing(7777)
        );
    }

    #[tokio::test]
    async fn a_posted_panel_without_a_row_is_adopted_after_a_restart() {
        let (_db, engine, _port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        panel_port
            .history
            .lock()
            .expect("lock")
            .push(TempVoicePanelMessage {
                message_id: 7777,
                has_embeds: false,
                has_components: true,
                embed_titles: Vec::new(),
                custom_ids: vec![format!("tv_lane:{LANE}:tv_limit_btn")],
            });

        let outcome = panels.show_my_lane(1, LANE).await;

        assert_eq!(outcome, PostOutcome::Existing(7777));
        assert_eq!(panel_port.posts(), 0);
        assert_eq!(rows(&engine).await, 1);
    }

    fn publish_disabled(body: &str) -> bool {
        fn find(value: &Value) -> Option<bool> {
            let id = value["custom_id"].as_str().unwrap_or_default();
            if id.ends_with(crate::lfg_panel::LFG_PUBLISH_LANE_CUSTOM_ID) {
                return Some(value["disabled"] == true);
            }
            match value {
                Value::Array(items) => items.iter().find_map(find),
                Value::Object(entries) => entries.values().find_map(find),
                _ => None,
            }
        }
        find(&serde_json::from_str(body).expect("json")).expect("publish button")
    }

    async fn reservation_fails(engine: &TempVoiceEngine) -> bool {
        let mut probe = engine.store.pool.begin().await.expect("begin");
        let inserted = sqlx::query(
            "INSERT INTO voice.lfg_posts (guild_id, forum_channel_id, lane_id, owner_id, mode, requested_slots, status, expires_at)
             VALUES (1, 900, $1, $2, 'casual', 2, 'creating', now() + INTERVAL '1 day')",
        )
        .bind(LANE as i64)
        .bind(OWNER as i64)
        .execute(&mut *probe)
        .await;
        probe.rollback().await.expect("rollback");
        inserted.is_err()
    }

    async fn add_post(engine: &TempVoiceEngine, lane_id: Option<i64>, owner_id: u64, status: &str) {
        sqlx::query(
            "INSERT INTO voice.lfg_posts (guild_id, forum_channel_id, lane_id, owner_id, mode, requested_slots, status, expires_at)
             VALUES (1, 900, $1, $2, 'casual', 2, $3, now() + INTERVAL '1 day')",
        )
        .bind(lane_id)
        .bind(owner_id as i64)
        .bind(status)
        .execute(&engine.store.pool)
        .await
        .expect("post");
    }

    async fn clear_posts(engine: &TempVoiceEngine) {
        sqlx::query("DELETE FROM voice.lfg_posts")
            .execute(&engine.store.pool)
            .await
            .expect("clear");
    }

    #[tokio::test]
    async fn publishing_is_enabled_exactly_while_a_reservation_can_succeed() {
        let (_db, engine, _port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        queue(&panels).await;
        assert!(!publish_disabled(
            &serde_json::to_string(&panel_port.posts.lock().expect("lock")[0].1).expect("json")
        ));

        let cases: [(Option<i64>, u64, &str); 4] = [
            (None, OWNER, "creating"),
            (Some(6000), OWNER, "open"),
            (Some(LANE as i64), 999, "open"),
            (Some(LANE as i64), OWNER, "closed"),
        ];
        for (lane_id, owner_id, status) in cases {
            add_post(&engine, lane_id, owner_id, status).await;
            panels.sync().await;
            let grey = panel_port.edits().pop().expect("grey edit");
            assert!(publish_disabled(&grey), "{status} {lane_id:?}");
            assert!(reservation_fails(&engine).await, "{status} {lane_id:?}");

            clear_posts(&engine).await;
            panels.sync().await;
            let ready = panel_port.edits().pop().expect("ready edit");
            assert!(!publish_disabled(&ready), "{status} {lane_id:?}");
            assert!(!reservation_fails(&engine).await, "{status} {lane_id:?}");
        }

        add_post(&engine, None, OWNER, "open").await;
        panels.sync().await;
        assert!(publish_disabled(&panel_port.edits().pop().expect("grey")));
        sqlx::query("UPDATE voice.lfg_posts SET status = 'expired'")
            .execute(&engine.store.pool)
            .await
            .expect("expire");
        panels.sync().await;
        assert!(!publish_disabled(&panel_port.edits().pop().expect("ready")));
    }

    #[tokio::test]
    async fn an_absent_owner_frees_the_panel_until_the_claim() {
        let (_db, engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        queue(&panels).await;

        members(&port, LANE, &[101]);
        panels.sync().await;
        let free = panel_port.edits().pop().expect("free edit");
        assert!(free.contains("Dieser Kanal ist frei"));
        assert!(!free.contains("Kanal verwalten\\n"));

        engine.claim_owner(1, LANE, 101).await.expect("claim");
        panels.sync().await;
        let owned = panel_port.edits().pop().expect("owned edit");
        assert!(owned.contains("Kanal verwalten"));
        assert!(!owned.contains("Dieser Kanal ist frei"));
    }

    #[tokio::test]
    async fn a_restart_refreshes_living_rows_and_removes_dead_ones() {
        let (_db, engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        queue(&panels).await;

        let restarted = LanePanels::new(engine.clone(), panel_port.clone(), Some(900));
        restarted.sync().await;
        assert_eq!(panel_port.edits().len(), 1);
        assert_eq!(panel_port.posts(), 1);

        engine.store.delete_lane(LANE).await.expect("delete");
        engine.state.lock().await.lanes.remove(&LANE);
        port.names.lock().expect("lock").remove(&LANE);
        restarted.sync().await;
        assert_eq!(rows(&engine).await, 0);
    }

    #[tokio::test]
    async fn rank_voice_lanes_get_no_panel() {
        let (_db, engine, _port, panel_port, panels) =
            lane_setup(crate::rank::MONITORED_CATEGORY_ID).await;
        queue(&panels).await;
        assert_eq!(panels.show_my_lane(1, LANE).await, PostOutcome::NotEligible);
        assert_eq!(panel_port.posts(), 0);
        assert_eq!(rows(&engine).await, 0);
    }

    fn routed(
        engine: Arc<TempVoiceEngine>,
        panels: Option<Arc<LanePanels>>,
    ) -> dl_discord::interactions::InteractionRouter {
        let mut router = dl_discord::interactions::InteractionRouter::new();
        crate::tempvoice::lane_panel::my_lane::register(&mut router, engine.clone(), panels);
        crate::tempvoice::interface::register(&mut router, engine, None, false);
        router
    }

    async fn click_my_lane(
        router: &dl_discord::interactions::InteractionRouter,
        user_id: u64,
    ) -> String {
        let custom_id = crate::router::MY_LANE_CUSTOM_ID;
        router
            .resolve_component(custom_id)
            .expect("route")
            .handle(dl_discord::interactions::BridgeInteraction {
                custom_id: custom_id.to_string(),
                guild_id: 1,
                user_id,
                ..Default::default()
            })
            .await
            .content
            .unwrap_or_default()
    }

    fn sit_in(port: &MockPort, user_id: u64, channel_id: u64) {
        port.voice
            .lock()
            .expect("lock")
            .insert((1, user_id), channel_id);
    }

    #[tokio::test]
    async fn my_lane_posts_once_and_then_links_the_existing_panel() {
        let (_db, engine, port, panel_port, panels) = lane_setup(CASUAL_CATEGORY).await;
        let router = routed(engine.clone(), Some(panels));
        sit_in(&port, 101, LANE);

        let first = click_my_lane(&router, 101).await;
        let second = click_my_lane(&router, 101).await;
        let outsider = click_my_lane(&router, 555).await;

        assert_eq!(panel_port.posts(), 1);
        assert!(first.contains("steht jetzt"), "{first}");
        assert!(first.contains("/5000/9001"), "{first}");
        assert!(second.contains("gibt es schon"), "{second}");
        assert!(second.contains("/5000/9001"), "{second}");
        assert_eq!(outsider, "Du musst dafür in einem Sprachkanal sein.");
    }

    #[tokio::test]
    async fn my_lane_refuses_channels_without_a_panel() {
        let (_db, engine, port, panel_port, panels) =
            lane_setup(crate::rank::MONITORED_CATEGORY_ID).await;
        let router = routed(engine.clone(), Some(panels));

        sit_in(&port, 101, LANE);
        let rank_lane = click_my_lane(&router, 101).await;
        sit_in(&port, 101, CASUAL_STAGING);
        let staging = click_my_lane(&router, 101).await;

        assert_eq!(rank_lane, "Für diesen Kanal gibt es kein Panel.");
        assert_eq!(staging, "Für diesen Kanal gibt es kein Panel.");
        assert_eq!(panel_port.posts(), 0);
    }

    #[tokio::test]
    async fn switch_off_posts_nothing_for_new_lanes_or_my_lane() {
        let (_db, engine, port, staging) = setup().await;
        let panel_port = Arc::new(PanelPort::default());
        let interface = crate::tempvoice::interface::TempVoiceInterface::with_lane_panels(
            engine.clone(),
            panel_port.clone(),
            false,
            false,
            None,
        );
        let router = routed(engine.clone(), None);
        interface.refresh_all_interfaces().await;
        sit_in(&port, OWNER, staging);
        engine
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: OWNER,
                channel_id: staging,
            })
            .await;
        let lane = engine.store.all_lanes().await.expect("lanes")[0].channel_id;
        members(&port, lane, &[OWNER]);
        sit_in(&port, OWNER, lane);

        let reply = click_my_lane(&router, OWNER).await;

        assert_eq!(reply, "Für diesen Kanal gibt es kein Panel.");
        assert_eq!(panel_port.posts(), 0);
        assert!(panel_port.edits().is_empty());
        assert_eq!(rows(&engine).await, 0);
    }

    #[tokio::test]
    async fn a_lane_created_by_the_engine_announces_itself() {
        let (_db, engine, port, staging) = setup().await;
        let panel_port = Arc::new(PanelPort::default());
        let panels = LanePanels::new(engine.clone(), panel_port.clone(), Some(900));
        panels.start();
        port.voice.lock().expect("lock").insert((1, OWNER), staging);
        engine
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: OWNER,
                channel_id: staging,
            })
            .await;
        let lane = engine.store.all_lanes().await.expect("lanes")[0].channel_id;
        members(&port, lane, &[OWNER]);

        for _ in 0..100 {
            if panel_port.posts() > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }

        let posts = panel_port.posts.lock().expect("lock");
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0, lane);
    }
}
