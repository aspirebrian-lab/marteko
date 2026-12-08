//! `log "Order {id of order} is paid"`: a line for whoever runs the server. What is
//! between `{` and `}` also goes along on its own, with a name, so it can be searched for.

use super::*;
use crate::parser::NoteLevel;

impl Compiler {
    pub(super) fn note(&mut self, level: NoteLevel, value: &Expr, tok: &Token, pad: &str) -> Result<String, Error> {
        if self.page_mode || !self.server_mode {
            return Err(tok_err(tok, "only a server has `log`").help("use `print` here"));
        }
        let whole;
        let parts = match &value.kind {
            ExprKind::Text(parts) => parts,
            _ => {
                whole = vec![TextPart::Expr(value.clone())];
                &whole
            }
        };
        let (mut pattern, mut made, mut names, mut values) = Default::default();
        let texts: [&mut String; 4] = [&mut pattern, &mut made, &mut names, &mut values];
        let [pattern, made, names, values] = texts;
        let mut known = HashSet::new();
        let mut count = 0;
        for part in parts {
            let e = match part {
                TextPart::Lit(s) => {
                    pattern.push_str(&s.replace('{', "{{").replace('}', "}}"));
                    continue;
                }
                TextPart::Expr(e) => e,
            };
            let (code, ty) = self.expr(e, None)?;
            if matches!(ty, Type::Password | Type::Secret) {
                return Err(err(e, format!("a {} is never in the log", ty.show()))
                    .help("many people and programs can read the log: leave this out"));
            }
            if !self.can(&ty, Can::Print) {
                return Err(err(e, format!("a {} cannot be in the log as a whole", ty.show()))
                    .help("use one of its fields, like `log \"New: {name of channel}\"`"));
            }
            write!(pattern, "{{__v{count}}}").unwrap();
            write!(made, "&({code}), ").unwrap();
            write!(names, "__v{count}, ").unwrap();
            let simple = matches!(ty, Type::Number | Type::Id | Type::Decimal | Type::Boolean | Type::Text);
            if let Some(name) = name_of(e).filter(|n| simple && known.insert(n.clone())) {
                write!(values, "({name:?}, __v{count}), ").unwrap();
            }
            count += 1;
        }
        let run = if self.testing { "no_log" } else { "log" };
        let call = format!("::marteko_server::{run}(::marteko_server::Level::{level:?}, format_args!({pattern:?}), &[{values}])");
        Ok(if count == 0 {
            format!("{pad}{call};\n")
        } else {
            format!("{pad}match ({made}) {{\n{pad}    ({names}) => {call},\n{pad}}}\n")
        })
    }
}

/// `id of order` is `order.id`, and `count of orders` is `orders.count`. A calculation
/// has no name.
fn name_of(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name(n) => Some(n.clone()),
        ExprKind::Field(of, field) => Some(format!("{}.{field}", name_of(of)?)),
        ExprKind::Count(of) => Some(format!("{}.count", name_of(of)?)),
        _ => None,
    }
}
