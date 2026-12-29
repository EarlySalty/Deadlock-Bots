use serde_json::{json, Value};

pub const COMPONENTS_V2_FLAG: u64 = 1 << 15;
pub const ACCENT_GOLD: u64 = 0xC8A86B;
pub const MAX_COMPONENTS: usize = 40;
pub const MAX_TEXT_CHARS: usize = 4000;

const TYPE_ACTION_ROW: u64 = 1;
const TYPE_BUTTON: u64 = 2;
const TYPE_SECTION: u64 = 9;
const TYPE_TEXT: u64 = 10;
const TYPE_THUMBNAIL: u64 = 11;
const TYPE_GALLERY: u64 = 12;
const TYPE_SEPARATOR: u64 = 14;
const TYPE_CONTAINER: u64 = 17;
const STYLE_LINK: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary = 1,
    Secondary = 2,
    Success = 3,
    Danger = 4,
}

pub fn container(components: Vec<Value>) -> Value {
    json!({
        "type": TYPE_CONTAINER,
        "accent_color": ACCENT_GOLD,
        "components": components,
    })
}

pub fn text(content: impl Into<String>) -> Value {
    json!({ "type": TYPE_TEXT, "content": content.into() })
}

pub fn section(texts: Vec<Value>, accessory: Value) -> Value {
    json!({
        "type": TYPE_SECTION,
        "components": texts,
        "accessory": accessory,
    })
}

pub fn thumbnail(url: &str) -> Value {
    json!({ "type": TYPE_THUMBNAIL, "media": { "url": url } })
}

pub fn separator() -> Value {
    json!({ "type": TYPE_SEPARATOR, "divider": true, "spacing": 1 })
}

pub fn gallery(urls: &[String]) -> Value {
    let items = urls
        .iter()
        .map(|url| json!({ "media": { "url": url } }))
        .collect::<Vec<_>>();
    json!({ "type": TYPE_GALLERY, "items": items })
}

pub fn attachment_url(filename: &str) -> String {
    format!("attachment://{filename}")
}

pub fn action_row(buttons: Vec<Value>) -> Value {
    json!({ "type": TYPE_ACTION_ROW, "components": buttons })
}

pub fn button(style: ButtonStyle, label: &str, custom_id: &str) -> Value {
    json!({
        "type": TYPE_BUTTON,
        "style": style as u8,
        "label": label,
        "custom_id": custom_id,
    })
}

pub fn link_button(label: &str, url: &str) -> Value {
    json!({
        "type": TYPE_BUTTON,
        "style": STYLE_LINK,
        "label": label,
        "url": url,
    })
}

pub fn walk<'a>(components: &'a [Value], visit: &mut dyn FnMut(&'a Value)) {
    for component in components {
        visit(component);
        if let Some(children) = component.get("components").and_then(Value::as_array) {
            walk(children, visit);
        }
        if let Some(accessory) = component.get("accessory") {
            walk(std::slice::from_ref(accessory), visit);
        }
    }
}

pub fn component_count(components: &[Value]) -> usize {
    let mut count = 0;
    walk(components, &mut |_| count += 1);
    count
}

pub fn text_chars(components: &[Value]) -> usize {
    let mut chars = 0;
    walk(components, &mut |component| {
        if component.get("type").and_then(Value::as_u64) == Some(TYPE_TEXT) {
            chars += component
                .get("content")
                .and_then(Value::as_str)
                .map_or(0, |content| content.chars().count());
        }
    });
    chars
}

pub fn validate_limits(components: &[Value]) -> Result<(), String> {
    let count = component_count(components);
    if count > MAX_COMPONENTS {
        return Err(format!(
            "Nachricht hat zu viele Komponenten: {count}/{MAX_COMPONENTS}"
        ));
    }
    let chars = text_chars(components);
    if chars > MAX_TEXT_CHARS {
        return Err(format!(
            "Nachricht hat zu viel Text: {chars}/{MAX_TEXT_CHARS} Zeichen"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_count_nested_components_and_accessories() {
        let nested = vec![container(vec![section(
            vec![text("abc")],
            button(ButtonStyle::Secondary, "Team", "team"),
        )])];
        assert_eq!(component_count(&nested), 4);
        assert_eq!(text_chars(&nested), 3);
        assert!(validate_limits(&nested).is_ok());

        let too_many = vec![container(vec![separator(); MAX_COMPONENTS])];
        assert!(validate_limits(&too_many).is_err());
        let too_long = vec![container(vec![
            text("ä".repeat(MAX_TEXT_CHARS / 2)),
            text("ä".repeat(MAX_TEXT_CHARS / 2 + 1)),
        ])];
        assert!(validate_limits(&too_long).is_err());
    }
}
