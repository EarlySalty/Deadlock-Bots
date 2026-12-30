use crate::support::{closing, sql_tokens};

const CLAUSE_STARTS: [&str; 21] = [
    "select",
    "from",
    "group",
    "order",
    "returning",
    "set",
    "values",
    "limit",
    "offset",
    "union",
    "intersect",
    "except",
    "join",
    "inner",
    "full",
    "cross",
    "insert",
    "update",
    "delete",
    "using",
    "conflict",
];

const BEFORE_A_GROUP: [&str; 9] = [
    "where", "and", "or", "on", "having", "when", "then", "else", "row",
];

#[derive(Clone, Copy, PartialEq)]
enum Operand {
    GuildColumn,
    OtherGuildColumn,
    Value,
}

fn at(tokens: &[String], index: usize) -> &str {
    tokens.get(index).map_or("", String::as_str)
}

fn before(tokens: &[String], index: usize) -> &str {
    index.checked_sub(1).map_or("", |i| at(tokens, i))
}

fn clause(tokens: &[String], index: usize) -> Option<bool> {
    match at(tokens, index) {
        "where" | "having" => Some(true),
        "on" => Some(at(tokens, index + 1) != "conflict" && before(tokens, index) != "distinct"),
        "from" if before(tokens, index) == "distinct" => None,
        "left" | "right" if at(tokens, index + 1) != "(" => Some(false),
        word => CLAUSE_STARTS.contains(&word).then_some(false),
    }
}

fn blocked_positions(tokens: &[String]) -> Vec<bool> {
    let mut frames: Vec<bool> = Vec::new();
    let mut positions = Vec::with_capacity(tokens.len());
    for index in 0..tokens.len() {
        match at(tokens, index) {
            "(" => {
                let outer = frames.last().copied().unwrap_or(false);
                frames.push(outer || matches!(before(tokens, index), "not" | "filter"));
            }
            ")" => {
                frames.pop();
            }
            ";" => frames.clear(),
            _ => {}
        }
        positions.push(frames.last().copied().unwrap_or(false));
    }
    positions
}

fn region_end(tokens: &[String], start: usize) -> usize {
    let mut depth = 0_usize;
    for index in start..tokens.len() {
        match at(tokens, index) {
            "(" => depth += 1,
            ")" if depth == 0 => return index,
            ")" => depth -= 1,
            ";" if depth == 0 => return index,
            _ if depth == 0 && clause(tokens, index).is_some() => return index,
            _ => {}
        }
    }
    tokens.len()
}

fn top_level(tokens: &[String], start: usize, end: usize) -> Vec<usize> {
    let mut depth = 0_usize;
    (start..end)
        .filter(|index| match at(tokens, *index) {
            "(" | "[" | "case" => {
                depth += 1;
                false
            }
            ")" | "]" | "end" => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

fn split(tokens: &[String], start: usize, end: usize, word: &str) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let mut from = start;
    for index in top_level(tokens, start, end) {
        if at(tokens, index) == word {
            parts.push((from, index));
            from = index + 1;
        }
    }
    parts.push((from, end));
    parts
}

fn expression_restricts(tokens: &[String], start: usize, end: usize) -> bool {
    let any_of = split(tokens, start, end, "or");
    if any_of.len() > 1 {
        return any_of
            .iter()
            .all(|(from, to)| expression_restricts(tokens, *from, *to));
    }
    let all_of = split(tokens, start, end, "and");
    if all_of.len() > 1 {
        return all_of
            .iter()
            .any(|(from, to)| expression_restricts(tokens, *from, *to));
    }
    if at(tokens, start) == "(" && closing(tokens, start) + 1 == end {
        let subquery = matches!(at(tokens, start + 1), "select" | "with");
        return !subquery && expression_restricts(tokens, start + 1, end - 1);
    }
    top_level(tokens, start, end)
        .into_iter()
        .any(|index| restricts(tokens, index))
}

fn is_guild_column(token: &str) -> bool {
    token == "guild_id" || token.ends_with(".guild_id")
}

fn items(tokens: &[String]) -> Vec<&[String]> {
    let mut depth = 0_usize;
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token.as_str() {
            "(" | "[" => depth += 1,
            ")" | "]" => depth = depth.saturating_sub(1),
            "," if depth == 0 => {
                parts.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&tokens[start..]);
    parts
}

fn single(item: &[String]) -> Operand {
    let cast_only = item.get(1).is_none_or(|token| token == "::");
    match item.first() {
        Some(token) if is_guild_column(token) && cast_only => Operand::GuildColumn,
        _ => Operand::Value,
    }
}

fn projected(query: &[String]) -> Vec<Operand> {
    let list = &query[1..];
    let end = list
        .iter()
        .position(|token| token == "from")
        .unwrap_or(list.len());
    items(&list[..end])
        .into_iter()
        .map(|item| match single(item) {
            Operand::GuildColumn => Operand::OtherGuildColumn,
            other => other,
        })
        .collect()
}

fn group(tokens: &[String], open: usize) -> &[String] {
    let end = closing(tokens, open);
    &tokens[(open + 1).min(end)..end]
}

fn grouped(inner: &[String]) -> Vec<Operand> {
    if at(inner, 0) == "select" {
        projected(inner)
    } else {
        items(inner).into_iter().map(single).collect()
    }
}

fn right_operand(tokens: &[String], start: usize) -> Vec<Operand> {
    match at(tokens, start) {
        "(" => grouped(group(tokens, start)),
        "row" => grouped(group(tokens, start + 1)),
        "any" | "some" => match group(tokens, start + 1) {
            inner if at(inner, 0) == "select" => projected(inner),
            _ => vec![Operand::Value],
        },
        "all" => vec![Operand::OtherGuildColumn],
        _ if at(tokens, start + 1) == "(" => vec![Operand::Value],
        token => vec![single(&[token.to_string()])],
    }
}

fn without_casts(tokens: &[String], mut end: usize) -> usize {
    while end >= 2
        && (before(tokens, end) == "::" || at(tokens, end) == "]" && before(tokens, end) == "[")
    {
        end -= 2;
    }
    end
}

fn opening(tokens: &[String], close: usize) -> usize {
    (0..close)
        .rev()
        .find(|open| at(tokens, *open) == "(" && closing(tokens, *open) == close)
        .unwrap_or(0)
}

fn left_operand(tokens: &[String], operator: usize) -> (usize, Vec<Operand>) {
    let Some(last) = operator.checked_sub(1) else {
        return (0, vec![Operand::Value]);
    };
    let end = without_casts(tokens, last);
    if at(tokens, end) != ")" {
        return (end, vec![single(&tokens[end..=end])]);
    }
    let open = opening(tokens, end);
    let name = before(tokens, open);
    let is_call = name.starts_with(|c: char| c.is_alphabetic())
        && !BEFORE_A_GROUP.contains(&name)
        && name != "not";
    if is_call {
        return (open - 1, vec![Operand::Value]);
    }
    (open, grouped(group(tokens, open)))
}

fn restricts(tokens: &[String], operator: usize) -> bool {
    let (membership, right_start) = match at(tokens, operator) {
        "=" => (false, operator + 1),
        "in" => (true, operator + 1),
        "is" if ["not", "distinct", "from"]
            .iter()
            .enumerate()
            .all(|(i, word)| at(tokens, operator + 1 + i) == *word) =>
        {
            (false, operator + 4)
        }
        _ => return false,
    };
    let (left_start, left) = left_operand(tokens, operator);
    if before(tokens, left_start) == "not" {
        return false;
    }
    let right = right_operand(tokens, right_start);
    (0..left.len().max(right.len())).any(|position| {
        let one = left.get(position).copied().unwrap_or(Operand::Value);
        let other = right.get(position).copied().unwrap_or(Operand::Value);
        match (one, other) {
            (Operand::GuildColumn, Operand::Value) => true,
            (Operand::Value, Operand::GuildColumn) => !membership,
            _ => false,
        }
    })
}

fn inserts_with_guild_id(tokens: &[String], reference: usize) -> bool {
    if before(tokens, reference) != "into" || before(tokens, reference - 1) != "insert" {
        return false;
    }
    let alias = if at(tokens, reference + 1) == "as" {
        2
    } else {
        0
    };
    let open = reference + 1 + alias;
    at(tokens, open) == "("
        && items(group(tokens, open))
            .iter()
            .any(|column| column.len() == 1 && column[0] == "guild_id")
}

pub fn restricts_guild(sql: &str, tables: &[String]) -> bool {
    let tokens = sql_tokens(sql);
    let references: Vec<usize> = (0..tokens.len())
        .filter(|index| tables.iter().any(|table| *table == tokens[*index]))
        .collect();
    let only_inserts = !references.is_empty()
        && references
            .iter()
            .all(|reference| inserts_with_guild_id(&tokens, *reference));
    if only_inserts {
        return true;
    }
    let blocked = blocked_positions(&tokens);
    (0..tokens.len()).any(|index| {
        clause(&tokens, index) == Some(true)
            && !blocked[index]
            && expression_restricts(&tokens, index + 1, region_end(&tokens, index + 1))
    })
}
