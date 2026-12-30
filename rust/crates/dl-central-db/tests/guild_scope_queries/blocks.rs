use crate::support::closing;

const STATEMENT_STARTS: [&str; 5] = ["select", "with", "insert", "update", "delete"];

const NOT_AN_ALIAS: [&str; 29] = [
    "where",
    "on",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "natural",
    "using",
    "group",
    "order",
    "having",
    "limit",
    "offset",
    "set",
    "values",
    "select",
    "returning",
    "for",
    "window",
    "fetch",
    "union",
    "intersect",
    "except",
    "default",
    "overriding",
    "with",
    "tablesample",
];

pub struct Blocks {
    pub owner: Vec<usize>,
    pub depth: Vec<usize>,
    pub parents: Vec<Option<usize>>,
}

pub struct Relation {
    pub at: usize,
    pub block: usize,
    pub name: String,
    pub qualifiers: Vec<String>,
    pub insert_target: bool,
}

struct Open {
    parent: Option<usize>,
    depth: usize,
    inserting: bool,
    insert_behind: Option<usize>,
}

pub fn at(tokens: &[String], index: usize) -> &str {
    tokens.get(index).map_or("", String::as_str)
}

pub fn before(tokens: &[String], index: usize) -> &str {
    index.checked_sub(1).map_or("", |i| at(tokens, i))
}

pub fn opens_block(tokens: &[String], index: usize) -> bool {
    at(tokens, index) == "(" && STATEMENT_STARTS.contains(&at(tokens, index + 1))
}

fn add(open: &mut Vec<Open>, parent: Option<usize>, depth: usize) -> usize {
    open.push(Open {
        parent,
        depth,
        inserting: false,
        insert_behind: None,
    });
    open.len() - 1
}

pub fn blocks(tokens: &[String]) -> Blocks {
    let mut open = Vec::new();
    let mut current = add(&mut open, None, 0);
    let mut frames: Vec<usize> = Vec::new();
    let mut owner = Vec::with_capacity(tokens.len());
    let mut depth = Vec::with_capacity(tokens.len());
    for index in 0..tokens.len() {
        let level = frames.len();
        let top = level == open[current].depth;
        match at(tokens, index) {
            "(" => {
                owner.push(current);
                depth.push(level);
                frames.push(current);
                if opens_block(tokens, index) {
                    current = add(&mut open, Some(current), level + 1);
                }
                continue;
            }
            ")" => current = frames.pop().unwrap_or(current),
            ";" if level == 0 => current = add(&mut open, None, 0),
            "union" | "intersect" | "except" if top => {
                let insert_behind = open[current].insert_behind;
                let parent = open[current].parent;
                current = add(&mut open, parent, level);
                open[current].insert_behind = insert_behind;
            }
            "insert" if top => open[current].inserting = true,
            "select" | "with" if top && open[current].inserting => {
                let insert = current;
                let parent = open[insert].parent;
                current = add(&mut open, parent, level);
                open[current].insert_behind = Some(insert);
            }
            "on" if top && at(tokens, index + 1) == "conflict" => {
                if let Some(insert) = open[current].insert_behind {
                    current = add(&mut open, Some(insert), level);
                }
            }
            _ => {}
        }
        owner.push(current);
        depth.push(frames.len());
    }
    Blocks {
        owner,
        depth,
        parents: open.iter().map(|block| block.parent).collect(),
    }
}

fn is_alias(token: &str) -> bool {
    token.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && !token.contains('.')
        && !NOT_AN_ALIAS.contains(&token)
}

fn relation(tokens: &[String], mut index: usize, insert_target: bool) -> (Relation, usize) {
    while matches!(at(tokens, index), "only" | "lateral") {
        index += 1;
    }
    let start = index;
    let mut name = String::new();
    if at(tokens, index) == "(" {
        index = closing(tokens, index) + 1;
    } else {
        name = at(tokens, index).to_string();
        index += 1;
        if !insert_target && at(tokens, index) == "(" {
            index = closing(tokens, index) + 1;
            name.clear();
        }
    }
    let mut alias = None;
    if at(tokens, index) == "as" {
        alias = Some(at(tokens, index + 1).to_string());
        index += 2;
    } else if is_alias(at(tokens, index)) {
        alias = Some(at(tokens, index).to_string());
        index += 1;
    }
    if !insert_target && alias.is_some() && at(tokens, index) == "(" {
        index = closing(tokens, index) + 1;
    }
    let qualifiers = match alias {
        Some(alias) => vec![alias],
        None => {
            let short = name.rsplit_once('.').map(|(_, short)| short.to_string());
            std::iter::once(name.clone()).chain(short).collect()
        }
    };
    let found = Relation {
        at: start,
        block: 0,
        name,
        qualifiers,
        insert_target,
    };
    (found, index)
}

fn starts_relations(tokens: &[String], index: usize) -> bool {
    match at(tokens, index) {
        "from" => before(tokens, index) != "distinct",
        "using" => at(tokens, index + 1) != "(" || opens_block(tokens, index + 1),
        "join" => true,
        "update" => !["do", "for", "key", "then"].contains(&before(tokens, index)),
        "into" => before(tokens, index) == "insert",
        _ => false,
    }
}

pub fn relations(tokens: &[String], blocks: &Blocks, tables: &[String]) -> Vec<Relation> {
    let mut found: Vec<Relation> = Vec::new();
    let mut block_depth = vec![usize::MAX; blocks.parents.len()];
    for (index, block) in blocks.owner.iter().enumerate() {
        block_depth[*block] = block_depth[*block].min(blocks.depth[index]);
    }
    for index in 0..tokens.len() {
        let block = blocks.owner[index];
        if blocks.depth[index] != block_depth[block] || !starts_relations(tokens, index) {
            continue;
        }
        let list = matches!(at(tokens, index), "from" | "using");
        let mut next = index + 1;
        loop {
            let (mut item, end) = relation(tokens, next, at(tokens, index) == "into");
            item.block = block;
            found.push(item);
            if !list || at(tokens, end) != "," {
                break;
            }
            next = end + 1;
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        if tables.contains(token) && !found.iter().any(|item| item.at == index) {
            found.push(Relation {
                at: index,
                block: blocks.owner[index],
                name: token.clone(),
                qualifiers: Vec::new(),
                insert_target: false,
            });
        }
    }
    found
}
