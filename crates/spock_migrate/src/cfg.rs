//! Parser for TLC `.cfg` configuration files.

#[derive(Clone, Debug, Default)]
pub struct TlcConfig {
    pub specification: Option<String>,
    pub init: Option<String>,
    pub next: Option<String>,
    pub constants: Vec<ConstAssignment>,
    pub invariants: Vec<String>,
    pub properties: Vec<String>,
    pub constraints: Vec<String>,
    pub action_constraints: Vec<String>,
    pub symmetry: Option<String>,
    pub view: Option<String>,
    pub check_deadlock: Option<bool>,
    pub alias: Option<String>,
    pub postcondition: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ConstAssignment {
    pub name: String,
    pub module: Option<String>,
    pub kind: AssignKind,
}

#[derive(Clone, Debug)]
pub enum AssignKind {
    /// `C = val` (model value, int, bool, string, or nested set of values).
    Value(CfgVal),
    /// `C <- Op` or `C <-[Mod] Op` (operator/constant override).
    Override(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CfgVal {
    Int(i64),
    Bool(bool),
    Str(String),
    ModelValue(String),
    Set(Vec<CfgVal>),
}

const KEYWORDS: &[&str] = &[
    "CONSTANT",
    "CONSTANTS",
    "INIT",
    "NEXT",
    "SPECIFICATION",
    "INVARIANT",
    "INVARIANTS",
    "PROPERTY",
    "PROPERTIES",
    "CONSTRAINT",
    "CONSTRAINTS",
    "ACTION_CONSTRAINT",
    "ACTION_CONSTRAINTS",
    "SYMMETRY",
    "VIEW",
    "CHECK_DEADLOCK",
    "POSTCONDITION",
    "ALIAS",
];

fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    Int(i64),
    Str(String),
    Eq,
    LArrow, // <-
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
}

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut depth = 0usize;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('(', Some('*')) => {
                chars.next();
                depth += 1;
            }
            ('*', Some(')')) if depth > 0 => {
                chars.next();
                depth -= 1;
            }
            ('\\', Some('*')) if depth == 0 => while chars.next_if(|&ch| ch != '\n').is_some() {},
            _ if depth > 0 => {}
            _ => out.push(c),
        }
    }
    out
}

fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    let clean = strip_comments(src);
    let bytes = clean.as_bytes();
    let mut i = 0;
    let mut toks = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'{' => {
                toks.push(Tok::LBrace);
                i += 1;
            }
            b'}' => {
                toks.push(Tok::RBrace);
                i += 1;
            }
            b'[' => {
                toks.push(Tok::LBracket);
                i += 1;
            }
            b']' => {
                toks.push(Tok::RBracket);
                i += 1;
            }
            b',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            b'=' => {
                toks.push(Tok::Eq);
                i += 1;
            }
            b'<' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                toks.push(Tok::LArrow);
                i += 2;
            }
            b'"' => {
                i += 1;
                let mut s = String::new();
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        s.push(bytes[i] as char);
                        i += 1;
                    } else {
                        s.push(bytes[i] as char);
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    i += 1;
                }
                toks.push(Tok::Str(s));
            }
            b'-' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let n = clean[start..i]
                    .parse::<i64>()
                    .map_err(|e| format!("bad integer in .cfg: {e}"))?;
                toks.push(Tok::Int(n));
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let n = clean[start..i]
                    .parse::<i64>()
                    .map_err(|e| format!("bad integer in .cfg: {e}"))?;
                toks.push(Tok::Int(n));
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'!')
                {
                    i += 1;
                }
                toks.push(Tok::Ident(clean[start..i].to_string()));
            }
            other => {
                // Skip rare punctuation like `(` / `)` around overrides if any.
                if other == b';' {
                    i += 1;
                } else {
                    return Err(format!("unexpected character '{}' in .cfg", other as char));
                }
            }
        }
    }
    Ok(toks)
}

fn parse_val(toks: &[Tok], pos: &mut usize) -> Result<CfgVal, String> {
    match toks.get(*pos) {
        Some(Tok::Int(n)) => {
            *pos += 1;
            Ok(CfgVal::Int(*n))
        }
        Some(Tok::Str(s)) => {
            *pos += 1;
            Ok(CfgVal::Str(s.clone()))
        }
        Some(Tok::Ident(s)) => {
            *pos += 1;
            match s.as_str() {
                "TRUE" => Ok(CfgVal::Bool(true)),
                "FALSE" => Ok(CfgVal::Bool(false)),
                _ => Ok(CfgVal::ModelValue(s.clone())),
            }
        }
        Some(Tok::LBrace) => {
            *pos += 1;
            let mut items = Vec::new();
            while !matches!(toks.get(*pos), Some(Tok::RBrace) | None) {
                items.push(parse_val(toks, pos)?);
                if matches!(toks.get(*pos), Some(Tok::Comma)) {
                    *pos += 1;
                }
            }
            if matches!(toks.get(*pos), Some(Tok::RBrace)) {
                *pos += 1;
            }
            Ok(CfgVal::Set(items))
        }
        other => Err(format!("expected constant value in .cfg, got {other:?}")),
    }
}

pub fn parse_cfg(src: &str) -> Result<TlcConfig, String> {
    let toks = tokenize(src)?;
    let mut cfg = TlcConfig::default();
    let mut i = 0;

    while i < toks.len() {
        let kw = match &toks[i] {
            Tok::Ident(s) if is_keyword(s) => {
                i += 1;
                s.as_str()
            }
            other => return Err(format!("expected .cfg keyword, got {other:?}")),
        };

        match kw {
            "SPECIFICATION" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.specification = Some(name.clone());
                    i += 1;
                }
            }
            "INIT" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.init = Some(name.clone());
                    i += 1;
                }
            }
            "NEXT" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.next = Some(name.clone());
                    i += 1;
                }
            }
            "SYMMETRY" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.symmetry = Some(name.clone());
                    i += 1;
                }
            }
            "VIEW" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.view = Some(name.clone());
                    i += 1;
                }
            }
            "ALIAS" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.alias = Some(name.clone());
                    i += 1;
                }
            }
            "POSTCONDITION" => {
                if let Some(Tok::Ident(name)) = toks.get(i) {
                    cfg.postcondition = Some(name.clone());
                    i += 1;
                }
            }
            "CHECK_DEADLOCK" => {
                if let Some(Tok::Ident(v)) = toks.get(i) {
                    cfg.check_deadlock = Some(match v.to_uppercase().as_str() {
                        "TRUE" => true,
                        "FALSE" => false,
                        _ => {
                            return Err(format!(
                                "expected TRUE/FALSE after CHECK_DEADLOCK, got {v}"
                            ));
                        }
                    });
                    i += 1;
                }
            }
            "INVARIANT" | "INVARIANTS" => {
                while let Some(Tok::Ident(name)) = toks.get(i) {
                    if is_keyword(name) {
                        break;
                    }
                    cfg.invariants.push(name.clone());
                    i += 1;
                }
            }
            "PROPERTY" | "PROPERTIES" => {
                while let Some(Tok::Ident(name)) = toks.get(i) {
                    if is_keyword(name) {
                        break;
                    }
                    cfg.properties.push(name.clone());
                    i += 1;
                }
            }
            "CONSTRAINT" | "CONSTRAINTS" => {
                while let Some(Tok::Ident(name)) = toks.get(i) {
                    if is_keyword(name) {
                        break;
                    }
                    cfg.constraints.push(name.clone());
                    i += 1;
                }
            }
            "ACTION_CONSTRAINT" | "ACTION_CONSTRAINTS" => {
                while let Some(Tok::Ident(name)) = toks.get(i) {
                    if is_keyword(name) {
                        break;
                    }
                    cfg.action_constraints.push(name.clone());
                    i += 1;
                }
            }
            "CONSTANT" | "CONSTANTS" => {
                while let Some(Tok::Ident(name)) = toks.get(i) {
                    if is_keyword(name) {
                        break;
                    }
                    let cname = name.clone();
                    i += 1;
                    match toks.get(i) {
                        Some(Tok::Eq) => {
                            i += 1;
                            let module = if matches!(toks.get(i), Some(Tok::LBracket)) {
                                i += 1;
                                let m = match toks.get(i) {
                                    Some(Tok::Ident(ms)) => {
                                        i += 1;
                                        Some(ms.clone())
                                    }
                                    _ => None,
                                };
                                if matches!(toks.get(i), Some(Tok::RBracket)) {
                                    i += 1;
                                }
                                m
                            } else {
                                None
                            };
                            let val = parse_val(&toks, &mut i)?;
                            cfg.constants.push(ConstAssignment {
                                name: cname,
                                module,
                                kind: AssignKind::Value(val),
                            });
                        }
                        Some(Tok::LArrow) => {
                            i += 1;
                            let module = if matches!(toks.get(i), Some(Tok::LBracket)) {
                                i += 1;
                                let m = match toks.get(i) {
                                    Some(Tok::Ident(ms)) => {
                                        i += 1;
                                        Some(ms.clone())
                                    }
                                    _ => None,
                                };
                                if matches!(toks.get(i), Some(Tok::RBracket)) {
                                    i += 1;
                                }
                                m
                            } else {
                                None
                            };
                            let target = match toks.get(i) {
                                Some(Tok::Ident(t)) => {
                                    i += 1;
                                    t.clone()
                                }
                                other => {
                                    return Err(format!(
                                        "expected identifier after <- for {cname}, got {other:?}"
                                    ));
                                }
                            };
                            cfg.constants.push(ConstAssignment {
                                name: cname,
                                module,
                                kind: AssignKind::Override(target),
                            });
                        }
                        // Bare model value declaration `CONSTANTS a1 a2`
                        _ => {
                            cfg.constants.push(ConstAssignment {
                                name: cname.clone(),
                                module: None,
                                kind: AssignKind::Value(CfgVal::ModelValue(cname)),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    Ok(cfg)
}
