use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

use super::backend::{BackendError, FailureKind};
use super::types::{
    ContentBlock, ImageSource, Message, Role, StopReason, ToolChatRequest, ToolSpec,
};

static TOOL_USE_COUNTER: AtomicU64 = AtomicU64::new(0);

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
    let mut images = Vec::new();
    let user = transcript(&request.messages, &mut images)?;
    Ok(EmulatedPrompt {
        system: system_prompt(
            &request.system.text(),
            &request.tools,
            request.output_schema.is_some(),
        )?,
        user,
        images,
        schema: schema(&request.tools, request.output_schema.as_ref()),
    })
}

fn system_prompt(
    system: &str,
    tools: &[ToolSpec],
    structured: bool,
) -> Result<String, BackendError> {
    let mut prompt = system.trim().to_owned();
    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    prompt.push_str(if structured {
        "Reply only through the structured output. Put the final JSON object required by the caller directly into `answer` as an object, not a JSON string. Do not add an additional envelope or prose."
    } else {
        "Reply only through the structured output. Put your final reply for the user into `answer`."
    });
    if tools.is_empty() {
        return Ok(prompt);
    }
    let unmarked: Vec<ToolSpec> = tools
        .iter()
        .map(|tool| ToolSpec {
            cache_control: None,
            ..tool.clone()
        })
        .collect();
    let catalogue = serde_json::to_string(&unmarked)
        .map_err(|_| BackendError::new(FailureKind::InvalidRequest, "tools"))?;
    prompt.push_str(
        " You may call tools instead of answering. To call tools, leave `answer` out and put one or more calls into `tool_calls`; do not give a provisional answer before receiving tool results. Each call must have the tool `name` and an `input` object that matches the tool's input_schema. Tool results come back in the next turn inside <tool_result> elements. Only call tools from this list:\n",
    );
    prompt.push_str(&catalogue);
    Ok(prompt)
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

pub fn schema(tools: &[ToolSpec], output_schema: Option<&Value>) -> Value {
    let answer_schema = output_schema
        .cloned()
        .unwrap_or_else(|| json!({"type": "string"}));
    if tools.is_empty() {
        return json!({
            "type": "object",
            "properties": {"answer": answer_schema},
            "required": ["answer"],
            "additionalProperties": false
        });
    }
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    json!({
        "type": "object",
        "properties": {
            "answer": answer_schema,
            "tool_calls": {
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
            }
        },
        "additionalProperties": false
    })
}

pub fn decision(
    output: &Value,
    tools: &[ToolSpec],
    output_schema: Option<&Value>,
) -> Result<(Vec<ContentBlock>, StopReason), BackendError> {
    let invalid = |reason| BackendError::new(FailureKind::InvalidOutput, reason);
    let object = output.as_object().ok_or_else(|| invalid("not_object"))?;
    let calls = match object.get("tool_calls") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(calls)) => calls.clone(),
        Some(_) => return Err(invalid("tool_calls_not_array")),
    };
    let answer = match object.get("answer") {
        _ if output_schema.is_some() && !calls.is_empty() => None,
        None => None,
        Some(value) if output_schema.is_some() => {
            if !value.is_object() {
                return Err(invalid("answer_not_object"));
            }
            Some(serde_json::to_string(value).map_err(|_| invalid("answer_json"))?)
        }
        Some(value) => value
            .as_str()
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
            .filter(|name| tools.iter().any(|tool| tool.name == *name))
            .ok_or_else(|| invalid("unknown_tool"))?;
        let input = call
            .get("input")
            .filter(|input| input.is_object())
            .cloned()
            .ok_or_else(|| invalid("tool_input_not_object"))?;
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
        let (content, stop) =
            decision(&json!({"answer": " Haze "}), &[tool()], None).expect("final answer");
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
                decision(&output, &[tool()], None)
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
            schema(&[], Some(&output_schema))["required"],
            json!(["answer"])
        );
        for answer in [
            json!({"text":"Grounded","cited_evidence_ids":["receipt"],"claims":[]}),
            json!({"text":"","cited_evidence_ids":[],"claims":[]}),
        ] {
            let (content, stop) = decision(
                &json!({"answer":answer}),
                &request.tools,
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
                decision(&bad, &request.tools, request.output_schema.as_ref())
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
}
