use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

use super::backend::{BackendError, FailureKind};
use super::types::{
    ContentBlock, ImageSource, Message, Role, StopReason, ToolChatRequest, ToolChoice, ToolSpec,
};

static TOOL_USE_COUNTER: AtomicU64 = AtomicU64::new(0);

const ENVELOPE_TAGS: [(&str, &str); 11] = [
    ("<answer", "</answer>"),
    ("<assistant", "</assistant>"),
    ("<conversation", "</conversation>"),
    ("<user", "</user>"),
    ("<tool_call", "</tool_call>"),
    ("<tool_result", "</tool_result>"),
    ("<invoke", "</invoke>"),
    ("<parameter", "</parameter>"),
    ("<function_calls", "</function_calls>"),
    ("<antml:invoke", "</antml:invoke>"),
    ("<antml:parameter", "</antml:parameter>"),
];

pub struct EmulatedPrompt {
    pub system: String,
    pub user: String,
    pub images: Vec<ImageSource>,
    pub schema: Value,
}

pub fn prompt(request: &ToolChatRequest) -> Result<EmulatedPrompt, BackendError> {
    if request.messages.is_empty() || request.messages.last().map(|m| m.role) != Some(Role::User) {
        return Err(BackendError::new(
            FailureKind::InvalidRequest,
            "last_message_not_user",
        ));
    }
    if request
        .output_schema
        .as_ref()
        .is_some_and(|schema| schema.get("type").and_then(Value::as_str) != Some("object"))
    {
        return Err(BackendError::new(
            FailureKind::InvalidRequest,
            "output_schema_not_object",
        ));
    }
    request
        .tool_choice
        .check_against(&request.tools)
        .map_err(|reason| BackendError::new(FailureKind::InvalidRequest, reason))?;
    let mut images = Vec::new();
    let user = transcript(&request.messages, &mut images)?;
    Ok(EmulatedPrompt {
        system: system_prompt(
            &request.system.text(),
            &request.tools,
            &request.tool_choice,
            request.output_schema.is_some(),
        )?,
        user,
        images,
        schema: schema(
            &request.tools,
            &request.tool_choice,
            request.output_schema.as_ref(),
        ),
    })
}

fn tool_catalogue(tools: &[ToolSpec], only: Option<&str>) -> Result<String, BackendError> {
    let unmarked: Vec<ToolSpec> = tools
        .iter()
        .filter(|tool| only.is_none_or(|name| tool.name == name))
        .map(|tool| ToolSpec {
            cache_control: None,
            ..tool.clone()
        })
        .collect();
    serde_json::to_string(&unmarked)
        .map_err(|_| BackendError::new(FailureKind::InvalidRequest, "tools"))
}

fn system_prompt(
    system: &str,
    tools: &[ToolSpec],
    tool_choice: &ToolChoice,
    structured: bool,
) -> Result<String, BackendError> {
    let mut prompt = system.trim().to_owned();
    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    match tool_choice {
        ToolChoice::None => {
            prompt.push_str(answer_instruction(structured));
            return Ok(prompt);
        }
        ToolChoice::Auto if tools.is_empty() => {
            prompt.push_str(answer_instruction(structured));
            return Ok(prompt);
        }
        ToolChoice::Auto => {
            let catalogue = tool_catalogue(tools, None)?;
            prompt.push_str(if structured {
                "Reply only through the structured output. Put the final JSON object required by the caller directly into `answer` as an object, not a JSON string, or call tools through `tool_calls`. Do not add an additional envelope or prose."
            } else {
                "Reply only through the structured output. Put your final reply for the user into `answer`, or call tools through `tool_calls`."
            });
            prompt.push_str(
                " Every tool listed below is available in this conversation through `tool_calls`, even though it does not show up as a native tool. Never claim a listed tool is unavailable or missing; a tool counts as failed only when a <tool_result> says so. To call tools, leave `answer` out and put one or more calls into `tool_calls`; do not give a provisional answer before receiving tool results. Each call must have the tool `name` and an `input` object that matches the tool's input_schema. Tool results come back in the next turn inside <tool_result> elements. Only call tools from this list:\n",
            );
            prompt.push_str(&catalogue);
        }
        ToolChoice::Any => {
            let catalogue = tool_catalogue(tools, None)?;
            prompt.push_str(
                "Reply only through the structured output by placing one or more calls into `tool_calls`. A tool call is required in this turn; do not write a plain answer. Every tool listed below is available in this conversation through `tool_calls`, even though it does not show up as a native tool. Never claim a listed tool is unavailable or missing; a tool counts as failed only when a <tool_result> says so. Each call must have the tool `name` and an `input` object that matches the tool's input_schema. Tool results come back in the next turn inside <tool_result> elements. Only call tools from this list:\n",
            );
            prompt.push_str(&catalogue);
        }
        ToolChoice::Tool { name } => {
            let catalogue = tool_catalogue(tools, Some(name))?;
            let _ = writeln!(
                prompt,
                "Reply only through the structured output by calling `{name}` in `tool_calls`. Calling `{name}` is required in this turn; do not call any other tool and do not write a plain answer. `{name}` is available in this conversation through `tool_calls`, even though it does not show up as a native tool. Never claim `{name}` is unavailable or missing; a tool counts as failed only when a <tool_result> says so. Each call must have `name` set to `{name}` and an `input` object that matches its input_schema. Tool results come back in the next turn inside <tool_result> elements. Tool definition:"
            );
            prompt.push_str(&catalogue);
        }
    }
    Ok(prompt)
}

fn answer_instruction(structured: bool) -> &'static str {
    if structured {
        "Reply only through the structured output. Put the final JSON object required by the caller directly into `answer` as an object, not a JSON string. Do not add an additional envelope or prose."
    } else {
        "Reply only through the structured output. Put your final reply for the user into `answer`."
    }
}

fn transcript(messages: &[Message], images: &mut Vec<ImageSource>) -> Result<String, BackendError> {
    if let [Message {
        role: Role::User,
        content,
    }] = messages
    {
        let (attached, rest): (Vec<_>, Vec<_>) = content
            .iter()
            .partition(|block| matches!(block, ContentBlock::Image { .. }));
        if let [ContentBlock::Text { text, .. }] = rest.as_slice() {
            images.extend(attached.into_iter().filter_map(|block| match block {
                ContentBlock::Image { source, .. } => Some(source.clone()),
                _ => None,
            }));
            return Ok(text.clone());
        }
    }
    let mut out = String::from("<conversation>\n");
    for message in messages {
        let tag = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let _ = writeln!(out, "<{tag}>");
        for block in &message.content {
            render_block(&mut out, block, images)?;
        }
        let _ = writeln!(out, "</{tag}>");
    }
    out.push_str("</conversation>\nContinue the conversation as the assistant.");
    Ok(out)
}

fn render_block(
    out: &mut String,
    block: &ContentBlock,
    images: &mut Vec<ImageSource>,
) -> Result<(), BackendError> {
    match block {
        ContentBlock::Image { source, .. } => {
            images.push(source.clone());
            let _ = writeln!(out, "<image index=\"{}\"/>", images.len());
        }
        ContentBlock::Text { text, .. } => {
            let _ = writeln!(out, "{text}");
        }
        ContentBlock::ToolUse {
            id, name, input, ..
        } => {
            let input = serde_json::to_string(input)
                .map_err(|_| BackendError::new(FailureKind::InvalidRequest, "tool_input"))?;
            let _ = writeln!(
                out,
                "<tool_call id=\"{}\" name=\"{}\">{input}</tool_call>",
                attribute(id),
                attribute(name)
            );
        }
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
            ..
        } => {
            let _ = writeln!(
                out,
                "<tool_result id=\"{}\" error=\"{is_error}\">{}</tool_result>",
                attribute(tool_use_id),
                content.text()
            );
        }
    }
    Ok(())
}

fn attribute(value: &str) -> String {
    value
        .chars()
        .filter(|character| !matches!(character, '"' | '<' | '>'))
        .collect()
}

fn tool_calls_schema(names: &[&str], min_items: Option<u64>) -> Value {
    let mut field = json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "enum": names},
                "input": {"type": "object"}
            },
            "required": ["name", "input"],
            "additionalProperties": false
        }
    });
    if let Some(min) = min_items {
        field["minItems"] = json!(min);
    }
    field
}

pub fn schema(
    tools: &[ToolSpec],
    tool_choice: &ToolChoice,
    output_schema: Option<&Value>,
) -> Value {
    let answer_schema = output_schema
        .cloned()
        .unwrap_or_else(|| json!({"type": "string"}));
    match tool_choice {
        ToolChoice::None => json!({
            "type": "object",
            "properties": {"answer": answer_schema},
            "required": ["answer"],
            "additionalProperties": false
        }),
        ToolChoice::Auto if tools.is_empty() => json!({
            "type": "object",
            "properties": {"answer": answer_schema},
            "required": ["answer"],
            "additionalProperties": false
        }),
        ToolChoice::Auto => {
            let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
            json!({
                "type": "object",
                "properties": {
                    "answer": answer_schema,
                    "tool_calls": tool_calls_schema(&names, None)
                },
                "additionalProperties": false
            })
        }
        ToolChoice::Any => {
            let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
            json!({
                "type": "object",
                "properties": {
                    "tool_calls": tool_calls_schema(&names, Some(1))
                },
                "required": ["tool_calls"],
                "additionalProperties": false
            })
        }
        ToolChoice::Tool { name } => json!({
            "type": "object",
            "properties": {
                "tool_calls": tool_calls_schema(&[name.as_str()], Some(1))
            },
            "required": ["tool_calls"],
            "additionalProperties": false
        }),
    }
}

fn tool_allowed(name: &str, tools: &[ToolSpec], tool_choice: &ToolChoice) -> bool {
    let known = tools.iter().any(|tool| tool.name == name);
    match tool_choice {
        ToolChoice::Auto | ToolChoice::Any => known,
        ToolChoice::Tool { name: required } => known && name == required,
        ToolChoice::None => false,
    }
}

fn strip_suffix_ignore_ascii_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let split = text.len().checked_sub(suffix.len())?;
    let tail = text.get(split..)?;
    tail.eq_ignore_ascii_case(suffix)
        .then(|| text.get(..split))
        .flatten()
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn strip_trailing_envelope_tags(text: &str) -> &str {
    let mut current = text;
    let mut stripped = false;
    loop {
        let trimmed = current.trim_end();
        let Some(prefix) = ENVELOPE_TAGS.iter().find_map(|(open, close)| {
            let rest = strip_suffix_ignore_ascii_case(trimmed, close)?;
            if contains_ignore_ascii_case(rest, open) {
                None
            } else {
                Some(rest)
            }
        }) else {
            return if stripped { trimmed } else { current };
        };
        current = prefix;
        stripped = true;
    }
}

fn clean_value(value: &mut Value) {
    match value {
        Value::String(text) => {
            let cleaned = strip_trailing_envelope_tags(text);
            if cleaned.len() != text.len() {
                *text = cleaned.to_owned();
            }
        }
        Value::Array(items) => {
            for item in items {
                clean_value(item);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                clean_value(item);
            }
        }
        _ => {}
    }
}

pub fn decision(
    output: &Value,
    tools: &[ToolSpec],
    tool_choice: &ToolChoice,
    output_schema: Option<&Value>,
) -> Result<(Vec<ContentBlock>, StopReason), BackendError> {
    let invalid = |reason| BackendError::new(FailureKind::InvalidOutput, reason);
    let object = output.as_object().ok_or_else(|| invalid("not_object"))?;
    let calls = match object.get("tool_calls") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(calls)) => calls.clone(),
        Some(_) => return Err(invalid("tool_calls_not_array")),
    };
    if tool_choice.forces_tool() {
        if object.keys().any(|key| key != "tool_calls") {
            return Err(invalid("unexpected_property"));
        }
        if calls.is_empty() {
            return Err(invalid("missing_tool_calls"));
        }
    }
    if matches!(tool_choice, ToolChoice::None) && !calls.is_empty() {
        return Err(invalid("unexpected_tool_calls"));
    }
    let answer = match object.get("answer") {
        _ if output_schema.is_some() && !calls.is_empty() => None,
        None => None,
        Some(value) if output_schema.is_some() => {
            if !value.is_object() {
                return Err(invalid("answer_not_object"));
            }
            let mut cleaned = value.clone();
            clean_value(&mut cleaned);
            Some(serde_json::to_string(&cleaned).map_err(|_| invalid("answer_json"))?)
        }
        Some(value) => value
            .as_str()
            .map(strip_trailing_envelope_tags)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
    };

    let mut content = Vec::new();
    if let Some(text) = answer {
        content.push(ContentBlock::Text {
            text,
            cache_control: None,
        });
    }
    if calls.is_empty() {
        return if content.is_empty() {
            Err(invalid("empty_answer"))
        } else {
            Ok((content, StopReason::EndTurn))
        };
    }
    for call in calls {
        let name = call
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| tool_allowed(name, tools, tool_choice))
            .ok_or_else(|| invalid("unknown_tool"))?;
        let mut input = call
            .get("input")
            .filter(|input| input.is_object())
            .cloned()
            .ok_or_else(|| invalid("tool_input_not_object"))?;
        clean_value(&mut input);
        content.push(ContentBlock::ToolUse {
            id: tool_use_id(),
            name: name.to_owned(),
            input,
            cache_control: None,
        });
    }
    Ok((content, StopReason::ToolUse))
}

fn tool_use_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let counter = TOOL_USE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("toolu_gw{nanos:x}{counter:x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_chat::types::{
        CacheControl, ResultBlock, SystemBlock, SystemPrompt, ToolResultContent,
    };

    fn tool() -> ToolSpec {
        ToolSpec {
            name: "hero_lookup".into(),
            description: "Look up a hero".into(),
            cache_control: None,
            input_schema: json!({"type": "object", "properties": {"hero": {"type": "string"}}}),
        }
    }

    #[test]
    fn tool_calls_become_tool_use_blocks_with_unique_ids() {
        let (content, stop) = decision(
            &json!({"tool_calls": [{"name": "hero_lookup", "input": {"hero": "Haze"}}, {"name": "hero_lookup", "input": {}}]}),
            &[tool()],
            &ToolChoice::Auto,
            None,
        )
        .expect("tool round");
        assert_eq!(stop, StopReason::ToolUse);
        let ids: Vec<&str> = content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn answers_unknown_tools_and_empty_outputs_are_checked() {
        let (content, stop) = decision(
            &json!({"answer": " Haze "}),
            &[tool()],
            &ToolChoice::Auto,
            None,
        )
        .expect("final answer");
        assert_eq!(stop, StopReason::EndTurn);
        assert_eq!(
            content,
            vec![ContentBlock::Text {
                text: "Haze".into(),
                cache_control: None,
            }]
        );
        for output in [
            json!({"tool_calls": [{"name": "rm", "input": {}}]}),
            json!({"tool_calls": [{"name": "hero_lookup", "input": "x"}]}),
            json!({"answer": "  "}),
            json!([]),
        ] {
            assert_eq!(
                decision(&output, &[tool()], &ToolChoice::Auto, None)
                    .map(|_| ())
                    .err()
                    .map(|e| e.kind),
                Some(FailureKind::InvalidOutput)
            );
        }
    }

    #[test]
    fn explicit_output_schema_is_embedded_and_the_answer_is_serialized_once() {
        let output_schema = json!({"type":"object","properties":{"text":{"type":"string"},"cited_evidence_ids":{"type":"array","items":{"type":"string"}},"claims":{"type":"array"}},"required":["text","cited_evidence_ids","claims"],"additionalProperties":false});
        let request = ToolChatRequest {
            system: "Return the grounded JSON object".into(),
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "question".into(),
                    cache_control: None,
                }],
            }],
            tools: vec![tool()],
            max_tokens: None,
            tool_choice: Default::default(),
            output_schema: Some(output_schema.clone()),
        };
        let rendered = prompt(&request).expect("valid structured output");
        assert_eq!(rendered.schema["properties"]["answer"], output_schema);
        assert!(rendered.system.contains("as an object, not a JSON string"));
        assert_eq!(
            schema(&[], &ToolChoice::Auto, Some(&output_schema))["required"],
            json!(["answer"])
        );
        for answer in [
            json!({"text":"Grounded","cited_evidence_ids":["receipt"],"claims":[]}),
            json!({"text":"","cited_evidence_ids":[],"claims":[]}),
        ] {
            let (content, stop) = decision(
                &json!({"answer":answer}),
                &request.tools,
                &request.tool_choice,
                request.output_schema.as_ref(),
            )
            .expect("valid structured output");
            assert_eq!(stop, StopReason::EndTurn);
            let [ContentBlock::Text { text, .. }] = content.as_slice() else {
                panic!("expected one text block")
            };
            assert_eq!(
                serde_json::from_str::<Value>(text).expect("valid structured output"),
                answer
            );
        }
        let calls = json!([{"name":"hero_lookup","input":{"hero":"Haze"}}]);
        assert_eq!(
            decision(
                &json!({"tool_calls":calls}),
                &request.tools,
                &request.tool_choice,
                request.output_schema.as_ref()
            )
            .expect("valid structured output")
            .1,
            StopReason::ToolUse
        );
        for provisional in [
            json!({"text":"unverified"}),
            Value::Null,
            json!("unverified"),
        ] {
            let (content, stop) = decision(
                &json!({"answer":provisional,"tool_calls":calls}),
                &request.tools,
                &request.tool_choice,
                request.output_schema.as_ref(),
            )
            .expect("tool calls take precedence over provisional answers");
            assert_eq!(stop, StopReason::ToolUse);
            assert!(
                matches!(content.as_slice(), [ContentBlock::ToolUse { name, input, .. }] if name == "hero_lookup" && *input == json!({"hero":"Haze"}))
            );
        }
        for bad in [
            json!({"answer":"{\"text\":\"not an object\"}"}),
            json!({"answer":null}),
            json!({"answer":{"text":"x"},"tool_calls":[{"name":"unknown","input":{}}]}),
            json!({"answer":{"text":"x"},"tool_calls":[{"name":"hero_lookup","input":"invalid"}]}),
        ] {
            assert_eq!(
                decision(
                    &bad,
                    &request.tools,
                    &request.tool_choice,
                    request.output_schema.as_ref()
                )
                .expect_err("invalid structured output")
                .kind,
                FailureKind::InvalidOutput
            );
        }
    }

    #[test]
    fn cache_markers_leave_the_emulated_prompt_unchanged() {
        fn conversation(marker: Option<CacheControl>) -> ToolChatRequest {
            let text = |text: &str| ContentBlock::Text {
                text: text.into(),
                cache_control: marker,
            };
            ToolChatRequest {
                system: SystemPrompt::Blocks(vec![
                    SystemBlock::Text {
                        text: "sys".into(),
                        cache_control: marker,
                    },
                    SystemBlock::Text {
                        text: "ctx".into(),
                        cache_control: None,
                    },
                ]),
                messages: vec![
                    Message {
                        role: Role::User,
                        content: vec![text("earlier")],
                    },
                    Message {
                        role: Role::Assistant,
                        content: vec![ContentBlock::ToolUse {
                            id: "toolu_1".into(),
                            name: "hero_lookup".into(),
                            input: json!({"hero": "Haze"}),
                            cache_control: marker,
                        }],
                    },
                    Message {
                        role: Role::User,
                        content: vec![ContentBlock::ToolResult {
                            tool_use_id: "toolu_1".into(),
                            content: ToolResultContent::Blocks(vec![
                                ResultBlock::Text {
                                    text: "Haze".into(),
                                    cache_control: marker,
                                },
                                ResultBlock::Text {
                                    text: "assassin".into(),
                                    cache_control: None,
                                },
                            ]),
                            is_error: false,
                            cache_control: marker,
                        }],
                    },
                    Message {
                        role: Role::Assistant,
                        content: vec![text("answer")],
                    },
                    Message {
                        role: Role::User,
                        content: vec![text("question")],
                    },
                ],
                tools: vec![ToolSpec {
                    cache_control: marker,
                    ..tool()
                }],
                max_tokens: None,
                tool_choice: Default::default(),
                output_schema: None,
            }
        }
        let plain = prompt(&conversation(None)).expect("prompt");
        let marked = prompt(&conversation(Some(CacheControl::ephemeral()))).expect("prompt");
        assert_eq!(marked.system, plain.system);
        assert_eq!(marked.user, plain.user);
        assert_eq!(marked.schema, plain.schema);
        assert!(plain.system.starts_with("sys\n\nctx\n\n"));
        assert!(plain.user.contains(">Haze\nassassin</tool_result>"));
        assert!(!marked.system.contains("cache_control"));
        assert!(!marked.user.contains("cache_control"));
    }

    #[test]
    fn single_user_text_passes_through_and_history_is_rendered() {
        let single = ToolChatRequest {
            system: "sys".into(),
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "hi".into(),
                    cache_control: None,
                }],
            }],
            tools: Vec::new(),
            max_tokens: None,
            tool_choice: Default::default(),
            output_schema: None,
        };
        let rendered = prompt(&single).expect("prompt");
        assert_eq!(rendered.user, "hi");
        assert_eq!(rendered.schema["required"], json!(["answer"]));
        let mut round = single.clone();
        round.tools = vec![tool()];
        round.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "toolu_1".into(),
                name: "hero_lookup".into(),
                input: json!({"hero": "Haze"}),
                cache_control: None,
            }],
        });
        round.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "toolu_1".into(),
                content: "Haze is an assassin".into(),
                is_error: false,
                cache_control: None,
            }],
        });
        let rendered = prompt(&round).expect("prompt");
        assert!(rendered.user.contains(
            "<tool_call id=\"toolu_1\" name=\"hero_lookup\">{\"hero\":\"Haze\"}</tool_call>"
        ));
        assert!(rendered.user.contains(
            "<tool_result id=\"toolu_1\" error=\"false\">Haze is an assassin</tool_result>"
        ));
        assert!(rendered.system.starts_with("sys\n\n"));
        assert!(rendered.system.contains("hero_lookup"));
        assert_eq!(
            rendered.schema["properties"]["tool_calls"]["items"]["properties"]["name"]["enum"],
            json!(["hero_lookup"])
        );
        round.messages.pop();
        assert_eq!(
            prompt(&round).map(|_| ()).err().map(|e| e.kind),
            Some(FailureKind::InvalidRequest)
        );
    }

    fn second_tool() -> ToolSpec {
        ToolSpec {
            name: "submit_answer".into(),
            description: "Submit final answer".into(),
            cache_control: None,
            input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
        }
    }

    fn tool_request(tools: Vec<ToolSpec>, tool_choice: ToolChoice) -> ToolChatRequest {
        ToolChatRequest {
            system: "sys".into(),
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "question".into(),
                    cache_control: None,
                }],
            }],
            tools,
            max_tokens: None,
            tool_choice,
            output_schema: None,
        }
    }

    #[test]
    fn schema_and_prompt_adapt_to_each_tool_choice() {
        let tools = vec![tool(), second_tool()];

        let auto = prompt(&tool_request(tools.clone(), ToolChoice::Auto)).expect("auto");
        assert!(auto.schema["properties"].get("answer").is_some());
        assert!(auto.schema["properties"].get("tool_calls").is_some());
        assert!(auto.schema.get("required").is_none());
        assert!(auto.schema["properties"]["tool_calls"]
            .get("minItems")
            .is_none());
        assert_eq!(
            auto.schema["properties"]["tool_calls"]["items"]["properties"]["name"]["enum"],
            json!(["hero_lookup", "submit_answer"])
        );
        assert!(auto
            .system
            .contains("available in this conversation through `tool_calls`"));
        assert!(auto.system.contains("does not show up as a native tool"));
        assert!(auto.system.contains("<tool_result>"));
        assert!(auto.system.contains("`answer`"));

        let none = prompt(&tool_request(tools.clone(), ToolChoice::None)).expect("none");
        assert!(none.schema["properties"].get("answer").is_some());
        assert!(none.schema["properties"].get("tool_calls").is_none());
        assert_eq!(none.schema["required"], json!(["answer"]));
        assert!(!none.system.contains("hero_lookup"));

        let any = prompt(&tool_request(tools.clone(), ToolChoice::Any)).expect("any");
        assert!(any.schema["properties"].get("answer").is_none());
        assert_eq!(any.schema["required"], json!(["tool_calls"]));
        assert_eq!(any.schema["properties"]["tool_calls"]["minItems"], json!(1));
        assert_eq!(
            any.schema["properties"]["tool_calls"]["items"]["properties"]["name"]["enum"],
            json!(["hero_lookup", "submit_answer"])
        );
        assert!(any.system.contains("A tool call is required"));
        assert!(any
            .system
            .contains("available in this conversation through `tool_calls`"));
        assert!(any.system.contains("does not show up as a native tool"));
        assert!(any.system.contains("hero_lookup"));
        assert!(any.system.contains("submit_answer"));

        let named = prompt(&tool_request(
            tools,
            ToolChoice::Tool {
                name: "submit_answer".into(),
            },
        ))
        .expect("named");
        assert!(named.schema["properties"].get("answer").is_none());
        assert_eq!(named.schema["required"], json!(["tool_calls"]));
        assert_eq!(
            named.schema["properties"]["tool_calls"]["minItems"],
            json!(1)
        );
        assert_eq!(
            named.schema["properties"]["tool_calls"]["items"]["properties"]["name"]["enum"],
            json!(["submit_answer"])
        );
        assert!(named.system.contains("Calling `submit_answer` is required"));
        assert!(named.system.contains("submit_answer"));
        assert!(!named.system.contains("hero_lookup"));

        assert_eq!(
            prompt(&tool_request(Vec::new(), ToolChoice::Any))
                .err()
                .map(|e| e.kind),
            Some(FailureKind::InvalidRequest)
        );
        assert_eq!(
            prompt(&tool_request(
                vec![tool()],
                ToolChoice::Tool {
                    name: "missing".into(),
                }
            ))
            .err()
            .map(|e| e.kind),
            Some(FailureKind::InvalidRequest)
        );
    }

    #[test]
    fn decision_enforces_forced_and_none_tool_choices() {
        let tools = vec![tool(), second_tool()];
        let call_hero = json!({"tool_calls": [{"name": "hero_lookup", "input": {"hero": "Haze"}}]});
        let call_submit =
            json!({"tool_calls": [{"name": "submit_answer", "input": {"text": "ok"}}]});

        assert_eq!(
            decision(&call_hero, &tools, &ToolChoice::Any, None)
                .expect("any accepts listed tool")
                .1,
            StopReason::ToolUse
        );
        for rejected in [
            json!({"answer": "unavailable"}),
            json!({"tool_calls": []}),
            json!({"answer": "hi", "tool_calls": [{"name": "hero_lookup", "input": {}}]}),
            json!({"extra": 1, "tool_calls": [{"name": "hero_lookup", "input": {}}]}),
            json!({"tool_calls": [{"name": "unknown", "input": {}}]}),
        ] {
            assert_eq!(
                decision(&rejected, &tools, &ToolChoice::Any, None)
                    .err()
                    .map(|e| e.kind),
                Some(FailureKind::InvalidOutput),
                "{rejected}"
            );
        }

        let only_submit = ToolChoice::Tool {
            name: "submit_answer".into(),
        };
        assert_eq!(
            decision(&call_submit, &tools, &only_submit, None)
                .expect("tool choice accepts named tool")
                .1,
            StopReason::ToolUse
        );
        for rejected in [
            call_hero.clone(),
            json!({"answer": "text"}),
            json!({"tool_calls": []}),
            json!({"tool_calls": [
                {"name": "submit_answer", "input": {"text": "ok"}},
                {"name": "hero_lookup", "input": {}}
            ]}),
        ] {
            assert_eq!(
                decision(&rejected, &tools, &only_submit, None)
                    .err()
                    .map(|e| e.kind),
                Some(FailureKind::InvalidOutput),
                "{rejected}"
            );
        }

        assert_eq!(
            decision(&call_hero, &tools, &ToolChoice::None, None)
                .err()
                .map(|e| e.kind),
            Some(FailureKind::InvalidOutput)
        );
        assert_eq!(
            decision(&json!({"answer": "plain"}), &tools, &ToolChoice::None, None)
                .expect("none accepts answer")
                .1,
            StopReason::EndTurn
        );
    }

    #[test]
    fn stray_trailing_envelope_tags_are_stripped_from_answers_and_tool_inputs() {
        let tools = vec![second_tool()];
        let (content, stop) = decision(
            &json!({"answer": "Haze skaliert mit Spirit.\n</answer> "}),
            &tools,
            &ToolChoice::Auto,
            None,
        )
        .expect("cleaned answer");
        assert_eq!(stop, StopReason::EndTurn);
        assert_eq!(
            content,
            vec![ContentBlock::Text {
                text: "Haze skaliert mit Spirit.".into(),
                cache_control: None,
            }]
        );

        let (content, _) = decision(
            &json!({"answer": "Antwort</answer></invoke>"}),
            &tools,
            &ToolChoice::Auto,
            None,
        )
        .expect("chained tags cleaned");
        assert_eq!(
            content,
            vec![ContentBlock::Text {
                text: "Antwort".into(),
                cache_control: None,
            }]
        );

        assert_eq!(
            decision(
                &json!({"answer": " </ANSWER> "}),
                &tools,
                &ToolChoice::Auto,
                None
            )
            .err()
            .map(|e| e.kind),
            Some(FailureKind::InvalidOutput)
        );

        let (content, _) = decision(
            &json!({"answer": "Beispiel <answer>behalten</answer>"}),
            &tools,
            &ToolChoice::Auto,
            None,
        )
        .expect("balanced markup preserved");
        assert_eq!(
            content,
            vec![ContentBlock::Text {
                text: "Beispiel <answer>behalten</answer>".into(),
                cache_control: None,
            }]
        );

        let (content, stop) = decision(
            &json!({
                "tool_calls": [{
                    "name": "submit_answer",
                    "input": {
                        "status": "answered",
                        "text": "Haze hat 4 Fähigkeiten.\n</answer>",
                        "citations": ["hero:haze</assistant>"],
                        "nested": {"note": "unchanged </code>"}
                    }
                }]
            }),
            &tools,
            &ToolChoice::Tool {
                name: "submit_answer".into(),
            },
            None,
        )
        .expect("cleaned tool input");
        assert_eq!(stop, StopReason::ToolUse);
        let [ContentBlock::ToolUse { input, .. }] = content.as_slice() else {
            panic!("expected tool use block")
        };
        assert_eq!(input["text"], "Haze hat 4 Fähigkeiten.");
        assert_eq!(input["citations"][0], "hero:haze");
        assert_eq!(input["nested"]["note"], "unchanged </code>");
    }
}
