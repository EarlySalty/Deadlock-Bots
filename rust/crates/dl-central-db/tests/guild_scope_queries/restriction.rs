use crate::blocks::{at, before, blocks, opens_block, relations, Blocks, Relation};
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

#[derive(Clone, PartialEq)]
enum Operand {
    Column(String),
    Opaque,
    Value,
}

type Check<'a> = dyn Fn(&Operand, &Operand, bool) -> bool + 'a;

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
                let negated = outer || matches!(before(tokens, index), "not" | "filter");
                frames.push(negated && !opens_block(tokens, index));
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

fn expression_restricts(tokens: &[String], start: usize, end: usize, check: &Check) -> bool {
    let any_of = split(tokens, start, end, "or");
    if any_of.len() > 1 {
        return any_of
            .iter()
            .all(|(from, to)| expression_restricts(tokens, *from, *to, check));
    }
    let all_of = split(tokens, start, end, "and");
    if all_of.len() > 1 {
        return all_of
            .iter()
            .any(|(from, to)| expression_restricts(tokens, *from, *to, check));
    }
    if at(tokens, start) == "(" && closing(tokens, start) + 1 == end {
        let subquery = matches!(at(tokens, start + 1), "select" | "with");
        return !subquery && expression_restricts(tokens, start + 1, end - 1, check);
    }
    top_level(tokens, start, end)
        .into_iter()
        .any(|index| restricts(tokens, index, check))
}

fn is_guild_column(token: &str) -> bool {
    token == "guild_id" || token.ends_with(".guild_id")
}

fn is_other_server_column(token: &str) -> bool {
    let name = token.rsplit('.').next().unwrap_or(token);
    name.ends_with("_guild_id") && name != "home_guild_id"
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

fn computed(tokens: &[String]) -> Operand {
    match tokens
        .iter()
        .any(|token| is_guild_column(token) || is_other_server_column(token))
    {
        true => Operand::Opaque,
        false => Operand::Value,
    }
}

fn single(item: &[String]) -> Operand {
    let cast_only = item.get(1).is_none_or(|token| token == "::");
    match item.first() {
        Some(token) if is_guild_column(token) && cast_only => Operand::Column(token.clone()),
        _ => computed(item),
    }
}

fn projected(query: &[String]) -> Vec<Operand> {
    let list = &query[1..];
    let end = list
        .iter()
        .position(|token| token == "from")
        .unwrap_or(list.len());
    items(&list[..end]).into_iter().map(computed).collect()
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

fn case_end(tokens: &[String], start: usize) -> usize {
    let mut depth = 0_usize;
    for index in start..tokens.len() {
        match at(tokens, index) {
            "case" => depth += 1,
            "end" if depth == 1 => return index,
            "end" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    tokens.len()
}

fn case_start(tokens: &[String], end: usize) -> usize {
    (0..end)
        .rev()
        .find(|start| at(tokens, *start) == "case" && case_end(tokens, *start) == end)
        .unwrap_or(end)
}

fn right_operand(tokens: &[String], start: usize) -> Vec<Operand> {
    match at(tokens, start) {
        "(" => grouped(group(tokens, start)),
        "row" => grouped(group(tokens, start + 1)),
        "any" | "some" => match group(tokens, start + 1) {
            inner if at(inner, 0) == "select" => projected(inner),
            inner => vec![computed(inner)],
        },
        "all" => vec![Operand::Opaque],
        "case" => vec![computed(&tokens[start..case_end(tokens, start)])],
        _ if at(tokens, start + 1) == "(" => vec![computed(group(tokens, start + 1))],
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
    if at(tokens, end) == "end" {
        let start = case_start(tokens, end);
        return (start, vec![computed(&tokens[start..end])]);
    }
    if at(tokens, end) != ")" {
        return (end, vec![single(&tokens[end..=end])]);
    }
    let open = opening(tokens, end);
    let name = before(tokens, open);
    let is_call = name.starts_with(|c: char| c.is_alphabetic())
        && !BEFORE_A_GROUP.contains(&name)
        && name != "not";
    if is_call {
        return (open - 1, vec![computed(group(tokens, open))]);
    }
    (open, grouped(group(tokens, open)))
}

fn restricts(tokens: &[String], operator: usize, check: &Check) -> bool {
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
        let one = left.get(position).unwrap_or(&Operand::Value);
        let other = right.get(position).unwrap_or(&Operand::Value);
        check(one, other, membership)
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

struct Query<'a> {
    tokens: Vec<String>,
    tables: &'a [String],
    blocks: Blocks,
    relations: Vec<Relation>,
    blocked: Vec<bool>,
}

fn compares_any_guild_column(one: &Operand, other: &Operand, membership: bool) -> bool {
    match (one, other) {
        (Operand::Column(_), Operand::Value) => true,
        (Operand::Value, Operand::Column(_)) => !membership,
        _ => false,
    }
}

impl Query<'_> {
    fn per_server(&self, relation: usize) -> bool {
        self.tables.contains(&self.relations[relation].name)
    }

    fn only_relation(&self, block: usize) -> Option<usize> {
        let mut own = (0..self.relations.len()).filter(|index| {
            let relation = &self.relations[*index];
            relation.block == block && !relation.insert_target
        });
        match (own.next(), own.next()) {
            (Some(index), None) => Some(index),
            _ => None,
        }
    }

    fn named_relation(&self, block: usize, qualifier: &str) -> Option<usize> {
        let mut scope = Some(block);
        while let Some(block) = scope {
            let found = self.relations.iter().position(|relation| {
                relation.block == block && relation.qualifiers.iter().any(|q| q == qualifier)
            });
            if found.is_some() {
                return found;
            }
            scope = self.blocks.parents[block];
        }
        None
    }

    fn column_owner(&self, block: usize, column: &str) -> Option<usize> {
        let owner = match column.strip_suffix(".guild_id") {
            Some(qualifier) => self.named_relation(block, qualifier),
            None => self.only_relation(block),
        };
        owner.filter(|relation| self.per_server(*relation))
    }

    fn join_covers(&self, on: usize, relation: usize) -> bool {
        let block = self.blocks.owner[on];
        let join = (0..on).rev().find(|index| {
            self.tokens[*index] == "join"
                && self.blocks.owner[*index] == block
                && self.blocks.depth[*index] == self.blocks.depth[on]
        });
        let Some(join) = join else {
            return true;
        };
        let kind = match before(&self.tokens, join) {
            "outer" => before(&self.tokens, join - 1),
            kind => kind,
        };
        let position = self.relations[relation].at;
        match kind {
            "left" => position > join && position < on,
            "right" => position < join,
            "full" => false,
            _ => true,
        }
    }

    fn clauses(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.tokens.len())
            .filter(|index| clause(&self.tokens, *index) == Some(true) && !self.blocked[*index])
    }

    fn clause_restricts(&self, start: usize, check: &Check) -> bool {
        let end = region_end(&self.tokens, start + 1);
        expression_restricts(&self.tokens, start + 1, end, check)
    }

    fn is_restricted(&self, relation: usize, done: &[bool]) -> bool {
        let block = self.relations[relation].block;
        let owns = |column: &str| self.column_owner(block, column);
        let check = |one: &Operand, other: &Operand, membership: bool| match (one, other) {
            (Operand::Column(column), Operand::Value) => owns(column) == Some(relation),
            (Operand::Value, Operand::Column(column)) => {
                !membership && owns(column) == Some(relation)
            }
            (Operand::Column(one), Operand::Column(other)) if !membership => {
                match (owns(one), owns(other)) {
                    (Some(one), Some(other)) if one != other => {
                        one == relation && done[other] || other == relation && done[one]
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        self.clauses()
            .filter(|start| self.blocks.owner[*start] == block)
            .filter(|start| self.tokens[*start] != "on" || self.join_covers(*start, relation))
            .any(|start| self.clause_restricts(start, &check))
    }

    fn unrestricted(&self, references: &[usize]) -> Vec<usize> {
        let mut done = vec![false; self.relations.len()];
        for index in references {
            let relation = &self.relations[*index];
            done[*index] =
                relation.insert_target && inserts_with_guild_id(&self.tokens, relation.at);
        }
        loop {
            let next = references.iter().copied().find(|index| {
                !done[*index]
                    && !self.relations[*index].insert_target
                    && self.is_restricted(*index, &done)
            });
            let Some(next) = next else {
                break;
            };
            done[next] = true;
        }
        references
            .iter()
            .copied()
            .filter(|index| !done[*index])
            .collect()
    }
}

pub fn restricts_guild(sql: &str, tables: &[String]) -> bool {
    let tokens = sql_tokens(sql);
    let blocks = blocks(&tokens);
    let query = Query {
        relations: relations(&tokens, &blocks, tables),
        blocked: blocked_positions(&tokens),
        tokens,
        tables,
        blocks,
    };
    let references: Vec<usize> = (0..query.relations.len())
        .filter(|index| query.per_server(*index))
        .collect();
    if references.is_empty() {
        return query
            .clauses()
            .any(|start| query.clause_restricts(start, &compares_any_guild_column));
    }
    query.unrestricted(&references).is_empty()
}
