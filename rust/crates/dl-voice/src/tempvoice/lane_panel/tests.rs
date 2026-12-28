use dl_discord::components_v2 as kit;
use serde_json::Value;

use super::*;

fn owned_lane() -> OwnedLane {
    OwnedLane {
        owner_name: "Mo_*".to_string(),
        member_count: 4,
        limit: 6,
        mode: Some(LaneMode {
            label: "Casual",
            emoji: Some(router::ROUTER_EMOJI_CASUAL),
        }),
        can_kick: true,
        can_unban: true,
        can_publish: true,
        lfg_channel_id: Some(900),
    }
}

fn state(view: LanePanelView) -> LanePanelState {
    LanePanelState {
        lane_id: 77,
        name: "Chill Lane 1".to_string(),
        view,
    }
}

fn buttons(value: &Value, found: &mut Vec<(String, bool, u64)>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| buttons(item, found)),
        Value::Object(map) => {
            if let Some(custom_id) = map.get("custom_id").and_then(Value::as_str) {
                found.push((
                    custom_id.to_string(),
                    map.get("disabled").and_then(Value::as_bool) == Some(true),
                    map.get("style").and_then(Value::as_u64).unwrap_or(0),
                ));
            }
            map.values().for_each(|item| buttons(item, found));
        }
        _ => {}
    }
}

fn panel_buttons(components: &[Value]) -> Vec<(String, bool, u64)> {
    let mut found = Vec::new();
    components.iter().for_each(|item| buttons(item, &mut found));
    found
}

fn disabled(components: &[Value]) -> Vec<String> {
    panel_buttons(components)
        .into_iter()
        .filter(|(_, disabled, _)| *disabled)
        .map(|(custom_id, _, _)| custom_id)
        .collect()
}

#[test]
fn owned_panel_binds_grey_buttons_to_its_lane_within_limits() {
    let components = lane_panel_components(&state(LanePanelView::Owned(owned_lane())));
    kit::validate_limits(&components).expect("limits");
    let found = panel_buttons(&components);
    let actions: Vec<&str> = found
        .iter()
        .filter_map(|(custom_id, _, _)| parse_lane_action(custom_id))
        .map(|(lane, action)| {
            assert_eq!(lane, 77);
            action
        })
        .collect();
    assert_eq!(actions.len(), found.len());
    assert_eq!(
        actions,
        vec![
            ACTION_RENAME,
            ACTION_LIMIT,
            ACTION_MODE,
            ACTION_CLAIM,
            ACTION_KICK,
            ACTION_BAN,
            ACTION_UNBAN,
            crate::lfg_panel::LFG_PUBLISH_LANE_CUSTOM_ID,
        ]
    );
    assert!(found.iter().all(|(_, _, style)| *style == 2));
    assert_eq!(
        disabled(&components),
        vec![lane_action_id(77, ACTION_CLAIM)]
    );
    let text = serde_json::to_string(&components).expect("json");
    assert!(text.contains("4 von 6"));
    assert!(text.contains("Mo\\\\_\\\\*"));
}

#[test]
fn buttons_that_cannot_work_are_disabled() {
    let components = lane_panel_components(&state(LanePanelView::Owned(OwnedLane {
        can_kick: false,
        can_unban: false,
        can_publish: false,
        ..owned_lane()
    })));
    assert_eq!(
        disabled(&components),
        vec![
            lane_action_id(77, ACTION_CLAIM),
            lane_action_id(77, ACTION_KICK),
            lane_action_id(77, ACTION_UNBAN),
            lane_action_id(77, crate::lfg_panel::LFG_PUBLISH_LANE_CUSTOM_ID),
        ]
    );
}

#[test]
fn free_panel_offers_only_the_claim() {
    for claim_ready in [true, false] {
        let components = lane_panel_components(&state(LanePanelView::Free { claim_ready }));
        kit::validate_limits(&components).expect("limits");
        let found = panel_buttons(&components);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, lane_action_id(77, ACTION_CLAIM));
        assert_eq!(found[0].1, !claim_ready);
    }
}

#[test]
fn post_is_silent_and_pings_nobody() {
    let body = post_body(Vec::new());
    assert_eq!(
        body["flags"],
        serde_json::json!(kit::COMPONENTS_V2_FLAG | SUPPRESS_NOTIFICATIONS_FLAG)
    );
    assert_eq!(body["allowed_mentions"], serde_json::json!({ "parse": [] }));
}

#[test]
fn lane_action_ids_reject_incomplete_input() {
    assert_eq!(
        parse_lane_action("tv_lane:5:tv_kick_select:9"),
        Some((5, "tv_kick_select:9"))
    );
    for custom_id in [
        "tv_kick",
        "tv_lane:0:tv_kick",
        "tv_lane:x:tv_kick",
        "tv_lane:5:",
    ] {
        assert_eq!(parse_lane_action(custom_id), None, "{custom_id}");
    }
}

#[test]
fn print_panel_samples() {
    for view in [
        LanePanelView::Owned(owned_lane()),
        LanePanelView::Free { claim_ready: true },
    ] {
        let body = post_body(lane_panel_components(&state(view)));
        println!("{}", serde_json::to_string(&body).expect("json"));
    }
}
