//! S-expression parser for SMT-LIB2 solver responses (`(get-value ...)`, `(get-model)`).

/// A parsed SMT-LIB2 S-expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
}

impl Sexp {
    pub fn as_atom(&self) -> Option<&str> {
        match self {
            Sexp::Atom(s) => Some(s),
            Sexp::List(_) => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Sexp]> {
        match self {
            Sexp::List(items) => Some(items),
            Sexp::Atom(_) => None,
        }
    }
}

/// Parses one S-expression from `input`, returning it and the remaining slice.
pub fn parse_one(input: &str) -> Result<(Sexp, &str), String> {
    let mut p = Parser { src: input.as_bytes(), pos: 0 };
    p.skip_ws();
    let sexp = p.parse_sexp()?;
    Ok((sexp, &input[p.pos..]))
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b';' => {
                    while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn parse_sexp(&mut self) -> Result<Sexp, String> {
        self.skip_ws();
        if self.pos >= self.src.len() {
            return Err("unexpected end of SMT output".to_owned());
        }
        match self.src[self.pos] {
            b'(' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.pos >= self.src.len() {
                        return Err("unclosed `(` in SMT output".to_owned());
                    }
                    if self.src[self.pos] == b')' {
                        self.pos += 1;
                        return Ok(Sexp::List(items));
                    }
                    items.push(self.parse_sexp()?);
                }
            }
            b')' => Err("unexpected `)` in SMT output".to_owned()),
            b'|' => self.parse_quoted(),
            b'"' => self.parse_string(),
            _ => self.parse_atom(),
        }
    }

    fn parse_quoted(&mut self) -> Result<Sexp, String> {
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.src.len() && self.src[self.pos] != b'|' {
            self.pos += 1;
        }
        if self.pos >= self.src.len() {
            return Err("unclosed `|` symbol in SMT output".to_owned());
        }
        let s = String::from_utf8_lossy(&self.src[start..self.pos]).into_owned();
        self.pos += 1;
        Ok(Sexp::Atom(s))
    }

    fn parse_string(&mut self) -> Result<Sexp, String> {
        self.pos += 1;
        let mut bytes = Vec::new();
        while self.pos < self.src.len() {
            if self.src[self.pos] == b'"' {
                if self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'"' {
                    bytes.push(b'"');
                    self.pos += 2;
                } else {
                    self.pos += 1;
                    return Ok(Sexp::Atom(String::from_utf8_lossy(&bytes).into_owned()));
                }
            } else {
                bytes.push(self.src[self.pos]);
                self.pos += 1;
            }
        }
        Err("unclosed string in SMT output".to_owned())
    }

    fn parse_atom(&mut self) -> Result<Sexp, String> {
        let start = self.pos;
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b';' => break,
                _ => self.pos += 1,
            }
        }
        let s = String::from_utf8_lossy(&self.src[start..self.pos]).into_owned();
        Ok(Sexp::Atom(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_sexps_and_quoted_symbols() {
        let s =
            "((x (- 42)) (y |RM!val!0|) (z (store ((as const (Array Int Bool)) false) 1 true)))";
        let (parsed, rest) = parse_one(s).unwrap();
        assert!(rest.trim().is_empty());
        let list = parsed.as_list().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[1].as_list().unwrap()[1].as_atom(), Some("RM!val!0"));
    }
}
