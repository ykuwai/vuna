//! The `Plural-Forms` header of a catalogue: how many forms a language has and which one a number
//! takes. Slint reads the `plural=` expression when it bundles the catalogue, so a mistake in it
//! is a build error there; this reads it too, to say so before the build and to check the
//! catalogue's plural entries against it.

/// A parsed header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluralForms {
    pub count: usize,
    expr: Vec<Token>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Num(i64),
    N,
    Op(&'static str),
}

const OPS: &[&str] = &[
    "==", "!=", "<=", ">=", "&&", "||", "<", ">", "%", "?", ":", "(", ")", "!",
];

impl PluralForms {
    /// `nplurals=2; plural=(n != 1);`
    pub fn parse(header: &str) -> Result<Self, String> {
        let mut count = None;
        let mut expr = None;
        for part in header.split(';') {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            match key.trim() {
                "nplurals" => {
                    count =
                        Some(value.trim().parse::<usize>().map_err(|_| {
                            format!("nplurals is not a number: `{}`", value.trim())
                        })?);
                }
                "plural" => expr = Some(value.trim().to_owned()),
                _ => {}
            }
        }
        let count = count.ok_or("no nplurals")?;
        let expr = tokens(&expr.ok_or("no plural expression")?)?;
        let forms = Self { count, expr };
        // Parse once with a number so a malformed expression is found now.
        forms.which(1).map(|_| forms)
    }

    /// The form (0-based) that `n` takes.
    pub fn which(&self, n: i64) -> Result<i64, String> {
        let mut p = Parser {
            tokens: &self.expr,
            at: 0,
            n,
        };
        let value = p.ternary()?;
        if p.at != self.expr.len() {
            return Err("extra text after the expression".into());
        }
        Ok(value)
    }

    /// Whether every number from 0 to 1000 takes a form that exists, and every form is taken by
    /// some number.
    pub fn is_consistent(&self) -> Result<(), String> {
        let mut used = vec![false; self.count];
        for n in 0..=1000 {
            let form = self.which(n)?;
            match usize::try_from(form).ok().filter(|f| *f < self.count) {
                Some(f) => used[f] = true,
                None => {
                    return Err(format!(
                        "{n} takes form {form}, but nplurals is {}",
                        self.count
                    ));
                }
            }
        }
        match used.iter().position(|u| !u) {
            Some(f) => Err(format!("no number takes form {f}")),
            None => Ok(()),
        }
    }
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let c = bytes[at];
        if c.is_ascii_whitespace() {
            at += 1;
        } else if c.is_ascii_digit() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            out.push(Token::Num(
                text[start..at].parse().map_err(|_| "number too large")?,
            ));
        } else if c == b'n' {
            out.push(Token::N);
            at += 1;
        } else if let Some(op) = OPS.iter().find(|op| text[at..].starts_with(**op)) {
            out.push(Token::Op(op));
            at += op.len();
        } else {
            return Err(format!(
                "unexpected `{}` in the plural expression",
                &text[at..=at]
            ));
        }
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    n: i64,
}

impl Parser<'_> {
    fn eat(&mut self, op: &str) -> bool {
        if self.tokens.get(self.at) == Some(&Token::Op(OPS.iter().find(|o| **o == op).unwrap())) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn ternary(&mut self) -> Result<i64, String> {
        let cond = self.or()?;
        if self.eat("?") {
            let yes = self.ternary()?;
            if !self.eat(":") {
                return Err("expected `:`".into());
            }
            let no = self.ternary()?;
            return Ok(if cond != 0 { yes } else { no });
        }
        Ok(cond)
    }

    fn or(&mut self) -> Result<i64, String> {
        let mut v = self.and()?;
        while self.eat("||") {
            let r = self.and()?;
            v = i64::from(v != 0 || r != 0);
        }
        Ok(v)
    }

    fn and(&mut self) -> Result<i64, String> {
        let mut v = self.cmp()?;
        while self.eat("&&") {
            let r = self.cmp()?;
            v = i64::from(v != 0 && r != 0);
        }
        Ok(v)
    }

    fn cmp(&mut self) -> Result<i64, String> {
        let l = self.rem()?;
        for op in ["==", "!=", "<=", ">=", "<", ">"] {
            if self.eat(op) {
                let r = self.rem()?;
                return Ok(i64::from(match op {
                    "==" => l == r,
                    "!=" => l != r,
                    "<=" => l <= r,
                    ">=" => l >= r,
                    "<" => l < r,
                    _ => l > r,
                }));
            }
        }
        Ok(l)
    }

    fn rem(&mut self) -> Result<i64, String> {
        let mut v = self.unary()?;
        while self.eat("%") {
            let r = self.unary()?;
            if r == 0 {
                return Err("remainder by zero".into());
            }
            v %= r;
        }
        Ok(v)
    }

    fn unary(&mut self) -> Result<i64, String> {
        if self.eat("!") {
            return Ok(i64::from(self.unary()? == 0));
        }
        if self.eat("(") {
            let v = self.ternary()?;
            if !self.eat(")") {
                return Err("expected `)`".into());
            }
            return Ok(v);
        }
        match self.tokens.get(self.at) {
            Some(Token::Num(v)) => {
                self.at += 1;
                Ok(*v)
            }
            Some(Token::N) => {
                self.at += 1;
                Ok(self.n)
            }
            _ => Err("expected a number or `n`".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_rules_pick_the_expected_forms() {
        let english = PluralForms::parse("nplurals=2; plural=(n != 1);").unwrap();
        assert_eq!(
            [english.which(0), english.which(1), english.which(2)],
            [Ok(1), Ok(0), Ok(1)]
        );
        let japanese = PluralForms::parse("nplurals=1; plural=0;").unwrap();
        assert_eq!(japanese.which(5), Ok(0));
        let russian = PluralForms::parse(
            "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);",
        )
        .unwrap();
        let forms: Vec<i64> = [1, 2, 5, 11, 21, 22, 25, 111]
            .map(|n| russian.which(n).unwrap())
            .to_vec();
        assert_eq!(forms, [0, 1, 2, 2, 0, 1, 2, 2]);
    }

    #[test]
    fn every_rule_of_the_table_is_consistent() {
        for l in vuna_core::i18n::LANGUAGES {
            let rule =
                PluralForms::parse(l.plural_forms).unwrap_or_else(|e| panic!("{}: {e}", l.code));
            rule.is_consistent()
                .unwrap_or_else(|e| panic!("{}: {e}", l.code));
        }
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(PluralForms::parse("plural=(n != 1);").is_err());
        assert!(PluralForms::parse("nplurals=2;").is_err());
        assert!(PluralForms::parse("nplurals=2; plural=(n != 1;").is_err());
        assert!(PluralForms::parse("nplurals=2; plural=(n ~ 1);").is_err());
        let wrong = PluralForms::parse("nplurals=2; plural=(n != 1 ? 2 : 0);").unwrap();
        assert!(wrong.is_consistent().is_err());
        let unused = PluralForms::parse("nplurals=3; plural=(n != 1);").unwrap();
        assert!(unused.is_consistent().is_err());
    }
}
