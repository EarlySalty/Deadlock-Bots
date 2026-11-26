use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum ResponseError {
    #[error("Discord returned an unexpected empty response")]
    Empty,
    #[error("Discord returned an unexpected response status")]
    Status,
    #[error("Discord returned invalid JSON")]
    Json(#[from] serde_json::Error),
    #[error("Discord returned an invalid retry delay")]
    Retry,
    #[error("Discord archived thread pagination invalid or exhausted")]
    Pagination,
}

pub fn success_body(status: u16, method: &str, body: &str) -> Result<Value, ResponseError> {
    if !(200..300).contains(&status) {
        return Err(ResponseError::Status);
    }
    if status == 204 {
        return if matches!(method, "POST" | "PUT" | "PATCH" | "DELETE") && body.is_empty() {
            Ok(Value::Null)
        } else {
            Err(ResponseError::Empty)
        };
    }
    if body.trim().is_empty() {
        return Err(ResponseError::Empty);
    }
    let value: Value = serde_json::from_str(body)?;
    if value.is_null() {
        return Err(ResponseError::Empty);
    }
    Ok(value)
}

pub fn retry_delay(seconds: f64) -> Result<std::time::Duration, ResponseError> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(ResponseError::Retry);
    }
    std::time::Duration::try_from_secs_f64(seconds)
        .ok()
        .and_then(|value| value.checked_add(std::time::Duration::from_millis(100)))
        .ok_or(ResponseError::Retry)
}

pub fn archived_page(
    page: &Value,
    seen: &mut std::collections::HashSet<String>,
) -> Result<(Vec<Value>, Option<String>), ResponseError> {
    let threads = page
        .get("threads")
        .and_then(Value::as_array)
        .ok_or(ResponseError::Pagination)?;
    let more = page
        .get("has_more")
        .and_then(Value::as_bool)
        .ok_or(ResponseError::Pagination)?;
    if threads.len() > 100 {
        return Err(ResponseError::Pagination);
    }
    let next = if more {
        let cursor = threads
            .last()
            .and_then(|t| t["thread_metadata"]["archive_timestamp"].as_str())
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .ok_or(ResponseError::Pagination)?;
        if seen.len() >= 100 || !seen.insert(cursor.to_owned()) {
            return Err(ResponseError::Pagination);
        }
        Some(cursor.to_owned())
    } else {
        None
    };
    Ok((threads.clone(), next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_requires_json_except_explicit_mutation_no_content() {
        for body in ["", " ", "null", "[", "garbage"] {
            assert!(success_body(200, "GET", body).is_err());
        }
        assert_eq!(
            success_body(200, "GET", "[]").expect("array"),
            serde_json::json!([])
        );
        assert!(success_body(204, "GET", "").is_err());
        assert_eq!(
            success_body(204, "DELETE", "").expect("no content"),
            Value::Null
        );
        assert!(success_body(204, "DELETE", "{}").is_err());
        assert!(success_body(404, "GET", "{}").is_err());
    }

    #[test]
    fn archived_pages_require_progress_and_explicit_shape() {
        let mut seen = std::collections::HashSet::new();
        for page in [
            serde_json::json!({}),
            serde_json::json!({"threads":[],"has_more":true}),
            serde_json::json!({"threads":[{}],"has_more":true}),
        ] {
            assert!(archived_page(&page, &mut seen).is_err());
        }
        let page = serde_json::json!({"threads":[{"thread_metadata":{"archive_timestamp":"fixture"}}],"has_more":true});
        assert!(archived_page(&page, &mut seen).is_ok());
        assert!(archived_page(&page, &mut seen).is_err());
        assert!(archived_page(
            &serde_json::json!({"threads":[],"has_more":false}),
            &mut seen
        )
        .is_ok());
    }

    #[test]
    fn retry_delay_rejects_invalid_and_overflowing_values() {
        for seconds in [-1.0, f64::NAN, f64::INFINITY, f64::MAX, u64::MAX as f64] {
            assert!(retry_delay(seconds).is_err());
        }
        assert_eq!(
            retry_delay(0.5).expect("delay"),
            std::time::Duration::from_millis(600)
        );
    }
}
