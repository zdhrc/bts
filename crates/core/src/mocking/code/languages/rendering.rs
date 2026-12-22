//! Render functions, expressions, and runtime support into target-language source.

use crate::mocking::Helper;
use crate::mocking::ScorerLang;

use crate::mocking::code::lowering::code::{Expr, Function, Statement, Variable};

pub(in crate::mocking::code) fn expression(value: &Expr, lang: ScorerLang) -> String {
    expression_at(value, lang, 0)
}

fn expression_at(value: &Expr, lang: ScorerLang, context: u8) -> String {
    use crate::mocking::{BinOp, UnaryOp};
    let python = lang == ScorerLang::Python;
    let render = |value: &Expr| expression(value, lang);
    let at = |value: &Expr, context| expression_at(value, lang, context);
    let (text, precedence) = match value {
        Expr::Name(name) => (name.clone(), 10),
        Expr::Op(op) => (op_name(*op, lang).into(), 10),
        // a hole stands only while functions are compared, and none is left to print
        Expr::Hole => (String::new(), 10),
        Expr::Number(number) => (number.clone(), if number.starts_with('-') { 8 } else { 10 }),
        Expr::String(text) => (serde_json::to_string(text).unwrap(), 10),
        Expr::Bool(value) => (
            (if python {
                if *value { "True" } else { "False" }
            } else if *value {
                "true"
            } else {
                "false"
            })
            .into(),
            10,
        ),
        Expr::Null => ((if python { "None" } else { "null" }).into(), 10),
        Expr::Call {
            function,
            args,
            keywords,
        } => {
            let mut args: Vec<_> = args.iter().map(render).collect();
            if python {
                args.extend(keywords.iter().map(|(name, value)| format!("{name}={}", render(value))));
            } else if !keywords.is_empty() {
                args.push(render(&Expr::Object(keywords.clone())));
            }
            (format!("{}({})", at(function, 9), args.join(", ")), 9)
        }
        Expr::New { class, args } => (
            format!(
                "{}{class}({})",
                if python { "" } else { "new " },
                args.iter().map(render).collect::<Vec<_>>().join(", ")
            ),
            9,
        ),
        Expr::Binary { left, op, right } => {
            let (operator, prec) = match op {
                BinOp::Or => (if python { "or" } else { "||" }, 2),
                BinOp::And => (if python { "and" } else { "&&" }, 3),
                BinOp::Eq => (if python { "==" } else { "===" }, 5),
                BinOp::Ne => (if python { "!=" } else { "!==" }, 5),
                BinOp::Lt => ("<", 5),
                BinOp::Le => ("<=", 5),
                BinOp::Gt => (">", 5),
                BinOp::Ge => (">=", 5),
                BinOp::Add => ("+", 6),
                BinOp::Sub => ("-", 6),
                BinOp::Mul => ("*", 7),
                BinOp::Div => ("/", 7),
                BinOp::Rem => ("%", 7),
            };
            if matches!(op, BinOp::Eq | BinOp::Ne) && (matches!(**left, Expr::Null) || matches!(**right, Expr::Null)) {
                let side = if matches!(**left, Expr::Null) { right } else { left };
                let test = match (python, *op) {
                    (true, BinOp::Eq) => "is None",
                    (true, _) => "is not None",
                    (false, BinOp::Eq) => "== null",
                    _ => "!= null",
                };
                (format!("{} {test}", at(side, 6)), 5)
            } else {
                (
                    format!(
                        "{} {operator} {}",
                        at(left, if prec == 5 { 6 } else { prec }),
                        at(right, prec + 1)
                    ),
                    prec,
                )
            }
        }
        Expr::Unary { op, value } => {
            let (operator, prec) = match op {
                UnaryOp::Not => (if python { "not " } else { "!" }, if python { 4 } else { 8 }),
                UnaryOp::Neg => ("-", 8),
            };
            // two values that are not the same one are compared in one step
            if let (UnaryOp::Not, Expr::Identity(left, right)) = (op, &**value) {
                (
                    format!("{} {} {}", at(left, 6), if python { "is not" } else { "!==" }, at(right, 6)),
                    5,
                )
            } else if python && let (UnaryOp::Not, Expr::Contains(needle, target)) = (op, &**value) {
                (format!("{} not in {}", at(needle, 6), at(target, 6)), 5)
            } else {
                (format!("{operator}{}", at(value, prec + 1)), prec)
            }
        }
        Expr::Conditional { condition, yes, no } => (
            if python {
                format!("{} if {} else {}", at(yes, 2), at(condition, 2), at(no, 1))
            } else {
                format!("{} ? {} : {}", at(condition, 2), at(yes, 1), at(no, 1))
            },
            1,
        ),
        Expr::Member(value, name) => (format!("{}.{name}", at(value, 9)), 9),
        Expr::Index(value, index) => {
            if !python
                && let Expr::String(key) = &**index
                && identifier(key)
            {
                (format!("{}.{key}", at(value, 9)), 9)
            } else {
                (format!("{}[{}]", at(value, 9), render(index)), 9)
            }
        }
        Expr::Slice { value, start, end } => (
            if python {
                format!(
                    "{}[{}:{}]",
                    at(value, 9),
                    start.as_ref().map(|v| render(v)).unwrap_or_default(),
                    end.as_ref().map(|v| render(v)).unwrap_or_default()
                )
            } else {
                format!(
                    "{}.slice({}{})",
                    at(value, 9),
                    start.as_ref().map(|v| render(v)).unwrap_or("0".into()),
                    end.as_ref().map(|v| format!(", {}", render(v))).unwrap_or_default()
                )
            },
            9,
        ),
        Expr::Array(items) => (format!("[{}]", items.iter().map(render).collect::<Vec<_>>().join(", ")), 10),
        Expr::Object(fields) => {
            let fields = fields
                .iter()
                .map(|(key, value)| {
                    if !python && key != "__proto__" && matches!(value, Expr::Name(name) if name == key) {
                        return key.clone();
                    }
                    let key = if !python && identifier(key) && key != "__proto__" {
                        key.clone()
                    } else if !python && key == "__proto__" {
                        // a plain "__proto__" key would set the prototype
                        format!("[{}]", serde_json::to_string(key).unwrap())
                    } else {
                        serde_json::to_string(key).unwrap()
                    };
                    format!("{key}: {}", render(value))
                })
                .collect::<Vec<_>>()
                .join(", ");
            (
                if python || fields.is_empty() {
                    format!("{{{fields}}}")
                } else {
                    format!("{{ {fields} }}")
                },
                10,
            )
        }
        Expr::Spread(value) => (format!("{}{}", if python { "*" } else { "..." }, at(value, 2)), 1),
        Expr::Lambda { parameters, value } => {
            let params = parameters
                .iter()
                .map(|p| {
                    if python {
                        p.name.clone()
                    } else {
                        format!(
                            "{}{}",
                            p.name,
                            p.annotation.as_ref().map(|t| format!(": {t}")).unwrap_or_default()
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            (
                if python {
                    format!(
                        "lambda{space}{params}: {}",
                        render(value),
                        space = if params.is_empty() { "" } else { " " }
                    )
                } else {
                    format!("({params}) => ({})", render(value))
                },
                1,
            )
        }
        Expr::Map { item, iterable, value } => (
            if python {
                format!("[{} for {item} in {}]", render(value), render(iterable))
            } else {
                format!("{}.map(({item}: any) => ({}))", at(iterable, 9), render(value))
            },
            9,
        ),
        Expr::Template(parts) => {
            if python {
                let simple = parts.iter().all(|p| {
                    matches!(p, Expr::String(_)) || {
                        let t = render(p);
                        !t.contains('\'') && !t.contains('\\')
                    }
                });
                if simple {
                    let mut text = String::from("f\"");
                    for p in parts {
                        match p {
                            Expr::String(t) => text.push_str(
                                &crate::mocking::code::lowering::scoring::escape(t)
                                    .replace('{', "{{")
                                    .replace('}', "}}"),
                            ),
                            _ => text.push_str(&format!("{{{}}}", render(p).replace('"', "'"))),
                        }
                    }
                    text.push('"');
                    (text, 10)
                } else {
                    (
                        parts
                            .iter()
                            .map(|p| {
                                if matches!(p, Expr::String(_)) {
                                    render(p)
                                } else {
                                    format!("str({})", render(p))
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(" + "),
                        6,
                    )
                }
            } else {
                let mut text = String::from("`");
                for p in parts {
                    match p {
                        Expr::String(t) => text.push_str(&t.replace('\\', "\\\\").replace('`', "\\`").replace("${", "\\${")),
                        _ => text.push_str(&format!("${{{}}}", render(p))),
                    }
                }
                text.push('`');
                (text, 10)
            }
        }
        Expr::Identity(left, right) => (
            format!("{} {} {}", at(left, 6), if python { "is" } else { "===" }, at(right, 6)),
            5,
        ),
        Expr::Contains(needle, target) => (
            if python {
                format!("{} in {}", at(needle, 6), at(target, 6))
            } else {
                format!("{}.includes({})", at(target, 9), render(needle))
            },
            if python { 5 } else { 9 },
        ),
        Expr::Required(value) => {
            if python {
                return expression_at(value, lang, context);
            } else {
                (format!("{}!", at(value, 9)), 9)
            }
        }
        Expr::Read { value, .. } => return expression_at(value, lang, context),
    };
    if precedence < context { format!("({text})") } else { text }
}
fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(in crate::mocking::code) fn variable(variable: &Variable, lang: ScorerLang, indentation: usize) -> String {
    let indent = " ".repeat(indentation);
    let (prefix, name, value) = match variable {
        Variable::Declare {
            name,
            value,
            mutable,
            annotation,
        } => (
            if lang == ScorerLang::Python {
                ""
            } else if *mutable {
                "let "
            } else {
                "const "
            },
            if let Some(annotation) = annotation {
                format!("{name}: {annotation}")
            } else if lang == ScorerLang::Typescript && *mutable && matches!(value, Expr::Null) {
                format!("{name}: any")
            } else {
                name.clone()
            },
            value,
        ),
        Variable::Assign { name, value } => ("", expression(name, lang), value),
    };
    let value = expression(value, lang);
    let terminator = if lang == ScorerLang::Python { "" } else { ";" };
    format!("{indent}{prefix}{name} = {value}{terminator}\n")
}

pub(in crate::mocking::code) fn function(function: &Function, lang: ScorerLang, width: usize) -> String {
    let mut parameters = Vec::new();
    let mut keyword_only = false;
    for parameter in &function.parameters {
        if lang == ScorerLang::Python && parameter.keyword_only && !keyword_only {
            parameters.push("*".to_owned());
            keyword_only = true;
        }
        let mut text = if parameter.members.is_empty() {
            parameter.name.clone()
        } else {
            format!("{{ {} }}", parameter.members.join(", "))
        };
        if let Some(annotation) = &parameter.annotation {
            text.push_str(&format!(": {annotation}"));
        }
        if let Some(default) = &parameter.default {
            let separator = if lang == ScorerLang::Python && parameter.annotation.is_none() {
                "="
            } else {
                " = "
            };
            text.push_str(separator);
            text.push_str(&expression(default, lang));
        }
        parameters.push(text);
    }
    let parameters = parameters.join(", ");
    let asynchronous = if function.asynchronous { "async " } else { "" };
    let returns = function
        .returns
        .as_ref()
        .map(|value| format!("{}{value}", if lang == ScorerLang::Python { " -> " } else { ": " }))
        .unwrap_or_default();
    let doc = (function.doc.as_deref()).map(|text| text.replace("*/", "* /").replace(&"\"".repeat(3), &"'".repeat(3)));
    let mut source = match lang {
        ScorerLang::Python => format!(
            "{asynchronous}def {}({parameters}){returns}:\n{}",
            function.name,
            (doc.iter())
                .map(|text| format!("{:width$}{quotes}{text}{quotes}\n", "", quotes = "\"".repeat(3)))
                .collect::<String>()
        ),
        ScorerLang::Typescript => format!(
            "{}{}{asynchronous}function {}({parameters}){returns} {{\n",
            (doc.iter()).map(|text| format!("/** {text} */\n")).collect::<String>(),
            if function.exported { "export " } else { "" },
            function.name
        ),
    };
    // bind here since the root span can outlive this scope
    if let [
        before @ ..,
        Statement::Variable(Variable::Declare { name, value, .. }),
        Statement::TraceScope { scope, body },
    ] = function.body.as_slice()
        && name == "span"
        && matches!(scope, Expr::Name(n) if n == name)
        && matches!(value, Expr::Call {function,..} if matches!(&**function, Expr::Member(_,method) if method == "trace"))
    {
        source.push_str(&statements(before, lang, width, width));
        let trace = expression(value, lang);
        let indent = " ".repeat(width);
        if lang == ScorerLang::Python {
            source.push_str(&format!("{indent}with {trace} as span:\n"));
        } else {
            let returned = if self::returns(body) { "return " } else { "" };
            source.push_str(&format!("{indent}{returned}{trace}.run((span) => {{\n"));
        }
        source.push_str(&block(body, lang, width, width * 2));
        if lang == ScorerLang::Typescript {
            source.push_str(&format!("{indent}}});\n"));
        }
    } else {
        source.push_str(&statements(&function.body, lang, width, width));
    }
    if lang == ScorerLang::Python && function.body.is_empty() {
        source.push_str(&format!("{}pass\n", " ".repeat(width)));
    }
    if lang == ScorerLang::Typescript {
        source.push_str("}\n");
    }
    source
}

pub(in crate::mocking::code) fn statements(
    statements: &[Statement],
    lang: ScorerLang,
    width: usize,
    indentation: usize,
) -> String {
    let mut source = String::new();
    let indent = " ".repeat(indentation);
    for statement in statements {
        match statement {
            Statement::Variable(binding) => source.push_str(&variable(binding, lang, indentation)),
            Statement::Return(value) => source.push_str(&format!(
                "{indent}return {}{}\n",
                expression(value, lang),
                if lang == ScorerLang::Python { "" } else { ";" }
            )),
            Statement::Evaluate(value) => source.push_str(&format!(
                "{indent}{}{}\n",
                expression(value, lang),
                if lang == ScorerLang::Python { "" } else { ";" }
            )),
            Statement::Raise(value) => source.push_str(&format!(
                "{indent}{} {}{}\n",
                if lang == ScorerLang::Python { "raise" } else { "throw" },
                expression(value, lang),
                if lang == ScorerLang::Python { "" } else { ";" }
            )),
            Statement::If {
                condition,
                then_body,
                else_body,
            } => {
                if lang == ScorerLang::Python {
                    source.push_str(&format!("{indent}if {}:\n", expression(condition, lang)));
                    source.push_str(&block(then_body, lang, width, indentation + width));
                    if matches!(else_body.as_slice(), [Statement::If { .. }]) {
                        let nested = self::statements(else_body, lang, width, indentation);
                        source.push_str(&format!("{indent}el{}", nested.trim_start()));
                    } else if !else_body.is_empty() {
                        source.push_str(&format!("{indent}else:\n"));
                        source.push_str(&block(else_body, lang, width, indentation + width));
                    }
                } else {
                    source.push_str(&format!("{indent}if ({}) {{\n", expression(condition, lang)));
                    source.push_str(&block(then_body, lang, width, indentation + width));
                    source.push_str(&format!("{indent}}}"));
                    if matches!(else_body.as_slice(), [Statement::If { .. }]) {
                        let nested = self::statements(else_body, lang, width, indentation);
                        source.push_str(&format!(" else {}", nested.trim_start().trim_end()));
                    } else if !else_body.is_empty() {
                        source.push_str(" else {\n");
                        source.push_str(&block(else_body, lang, width, indentation + width));
                        source.push_str(&format!("{indent}}}"));
                    }
                    source.push('\n');
                }
            }
            Statement::Repeat { condition, body } => {
                let condition = expression(condition, lang);
                if lang == ScorerLang::Python {
                    source.push_str(&format!("{indent}while True:\n"));
                    source.push_str(&block(body, lang, width, indentation + width));
                    let inner = " ".repeat(indentation + width);
                    source.push_str(&format!("{inner}if not ({condition}):\n{inner}{}break\n", " ".repeat(width)));
                } else {
                    source.push_str(&format!("{indent}do {{\n"));
                    source.push_str(&block(body, lang, width, indentation + width));
                    source.push_str(&format!("{indent}}} while ({condition});\n"));
                }
            }
            Statement::ForRange { index, count, body } => {
                let count = expression(count, lang);
                source.push_str(&if lang == ScorerLang::Python {
                    format!("{indent}for {index} in range({count}):\n")
                } else {
                    format!("{indent}for (let {index} = 0; {index} < {count}; {index} += 1) {{\n")
                });
                source.push_str(&block(body, lang, width, indentation + width));
                if lang == ScorerLang::Typescript {
                    source.push_str(&format!("{indent}}}\n"));
                }
            }
            Statement::TraceScope { scope, body } => {
                let scope = expression(scope, lang);
                source.push_str(&if lang == ScorerLang::Python {
                    format!("{indent}with {scope}:\n")
                } else {
                    // a scope that hands nothing back is run, not returned
                    let returned = if returns(body) { "return " } else { "" };
                    format!("{indent}{returned}{scope}.run(() => {{\n")
                });
                source.push_str(&block(body, lang, width, indentation + width));
                if lang == ScorerLang::Typescript {
                    source.push_str(&format!("{indent}}});\n"));
                }
            }
            Statement::Function(nested) => {
                for line in self::function(nested, lang, width).lines() {
                    source.push_str(&format!("{indent}{line}\n"));
                }
            }
        }
    }
    source
}

fn returns(body: &[Statement]) -> bool {
    body.iter().any(|statement| match statement {
        Statement::Return(_) => true,
        Statement::If {
            then_body, else_body, ..
        } => returns(then_body) || returns(else_body),
        Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => returns(body),
        _ => false,
    })
}

fn block(body: &[Statement], lang: ScorerLang, width: usize, indentation: usize) -> String {
    if body.is_empty() && lang == ScorerLang::Python {
        format!("{}pass\n", " ".repeat(indentation))
    } else {
        statements(body, lang, width, indentation)
    }
}

// Pin tools and ignore ambient style settings so regeneration is deterministic.
pub(in crate::mocking::code) mod runtime {
    pub(in crate::mocking::code) const PYTHON_HELPERS: &str = r#"
import random as _random


def _draw(random_source):
    value = random_source()
    if type(value) not in (int, float) or not 0 <= value < 1:
        raise ValueError("random source must return a number in [0, 1)")
    return value


def _pick(count, random_source):
    return int(_draw(random_source) * count)


def _chance(chance, random_source):
    if type(chance) not in (int, float) or not 0 <= chance <= 1:
        raise ValueError("chance must be a number in [0, 1]")
    return _draw(random_source) < chance


def _select(index, readers):
    return readers[_count(index)]()


def _lazy(evaluate):
    state = 0
    value = None
    def read():
        nonlocal state, value
        if state == 1: raise ValueError("cyclic field or variable reference")
        if state == 0:
            state = 1
            try: value = evaluate()
            except Exception:
                state = 0
                raise
            state = 2
        return value
    return read


def _sequence(start, end):
    return list(range(_integer(start), _integer(end) + 1))


def _count(value):
    value = _integer(value)
    if value < 0: raise ValueError("count/index must be nonnegative")
    return value


def _len(value):
    value = _value(value)
    if type(value) not in (list, str): raise TypeError("len requires a list or string")
    return len(value)


def _index(value, key):
    if isinstance(value, dict):
        if type(key) is not str: raise TypeError("object key must be a string")
        return _field(value, key)
    if type(value) is not list: raise TypeError("index requires a list or object")
    return _force(value[_count(key)])


def _slice(value, start, end):
    if type(value) is not list: raise TypeError("slice requires a list")
    return value[0 if start is None else _count(start):len(value) if end is None else _count(end)]


def _integer(value):
    if type(value) is not int or abs(value) > 9007199254740991:
        raise TypeError("agent arithmetic requires safe integers")
    return value


def _arithmetic(op, left, right):
    if type(left) is float or type(right) is float:
        left, right = float(_num(left)), float(_num(right))
        if op == "+": result = left + right
        elif op == "-": result = left - right
        elif op == "*": result = left * right
        elif op == "/": result = left / right
        else: result = _math.fmod(left, right)
        return _num(result)
    left, right = _integer(left), _integer(right)
    if op in ("/", "%") and right == 0:
        raise ZeroDivisionError("division by zero")
    if op == "+": result = left + right
    elif op == "-": result = left - right
    elif op == "*": result = left * right
    else:
        quotient = (abs(left) // abs(right)) * (-1 if (left < 0) != (right < 0) else 1)
        result = quotient if op == "/" else left - quotient * right
    return _integer(result)


def _text(value):
    if type(value) is str: return value
    if type(value) is bool: return "true" if value else "false"
    if type(value) is float: return str(_num(value))
    return str(_integer(value))


def _field(value, key):
    if not isinstance(value, dict):
        raise TypeError("referenced value must be an object")
    return _force(value[key])


def _boolean(value):
    if type(value) is not bool:
        raise TypeError("condition must be a boolean")
    return value


def _equal(left, right):
    if left is None or right is None:
        return left is right
    scalar = lambda value: type(value) in (str, bool, int, float)
    if not scalar(left) or not scalar(right):
        raise TypeError("equality requires scalar values")
    numeric = lambda value: type(value) in (int, float)
    if type(left) is not type(right) and not (numeric(left) and numeric(right)):
        raise TypeError("equality requires compatible scalar types")
    return left == right
"#;

    pub(in crate::mocking::code) const TYPESCRIPT_HELPERS: &str = r#"
function _draw(randomSource: () => number): number {
    const value = randomSource();
    if (typeof value !== "number" || !(value >= 0 && value < 1)) {
        throw new RangeError("random source must return a number in [0, 1)");
    }
    return value;
}

function _pick(count: number, randomSource: () => number): number {
    return Math.floor(_draw(randomSource) * count);
}

function _chance(chance: unknown, randomSource: () => number): boolean {
    chance = _num(chance);
    if (typeof chance !== "number" || !(chance >= 0 && chance <= 1)) {
        throw new RangeError("chance must be a number in [0, 1]");
    }
    return _draw(randomSource) < chance;
}

function _select(index: unknown, readers: Array<() => unknown>): unknown {
    const position = _count(index);
    if (position >= readers.length) throw new RangeError("index out of bounds");
    return readers[position]();
}


function _lazy<T>(evaluate: () => T): () => T {
    let state = 0;
    let value: T;
    return () => {
        if (state === 1) throw new Error("cyclic field or variable reference");
        if (state === 0) {
            state = 1;
            try { value = evaluate(); } catch (error) { state = 0; throw error; }
            state = 2;
        }
        return value;
    };
}


function _sequence(start: unknown, end: unknown): number[] {
    const first = _integer(start);
    return Array.from({length: _integer(end) - first + 1}, (_, index) => first + index);
}

function _count(value: unknown): number {
    const result = _integer(value);
    if (result < 0) throw new RangeError("count/index must be nonnegative");
    return result;
}

function _len(value: unknown): number {
    value = _value(value);
    if (typeof value === "string") return Array.from(value).length;
    if (Array.isArray(value)) return value.length;
    throw new TypeError("len requires a list or string");
}

function _index<T extends Record<string, unknown>, K extends keyof T>(value: T, key: K): T[K];
function _index<T>(value: T[], key: unknown): T;
function _index<T>(value: Record<string, T>, key: unknown): T;
function _index(value: unknown, key: unknown): unknown;
function _index(value: unknown, key: unknown): unknown {
    if (Array.isArray(value)) {
        const index = _count(key);
        if (index >= value.length) throw new RangeError("index out of bounds");
        return _force(value[index]);
    }
    if (typeof key !== "string") throw new TypeError("object key must be a string");
    return _field(value, key);
}

function _slice<T>(value: T[], start: unknown, end: unknown): T[];
function _slice(value: unknown, start: unknown, end: unknown): unknown[];
function _slice(value: unknown, start: unknown, end: unknown): unknown[] {
    if (!Array.isArray(value)) throw new TypeError("slice requires a list");
    return value.slice(start === null ? 0 : _count(start), end === null ? value.length : _count(end));
}


function _integer(value: unknown): number {
    if (typeof value !== "number" || !Number.isSafeInteger(value)) {
        throw new TypeError("agent arithmetic requires safe integers");
    }
    return value;
}

function _arithmetic(op: string, left: unknown, right: unknown): number {
    if (_is_float(left) || _is_float(right)) {
        const a = _num(left), b = _num(right);
        if ((op === "/" || op === "%") && b === 0) throw new RangeError("division by zero");
        return _float(op === "+" ? a + b : op === "-" ? a - b : op === "*" ? a * b : op === "/" ? a / b : a % b);
    }
    const a = BigInt(_integer(left)), b = BigInt(_integer(right));
    if ((op === "/" || op === "%") && b === 0n) throw new RangeError("division by zero");
    const result = op === "+" ? a + b : op === "-" ? a - b : op === "*" ? a * b : op === "/" ? a / b : a % b;
    return _integer(Number(result));
}

function _text(value: unknown): string {
    if (typeof value === "string" || typeof value === "boolean") return String(value);
    if (value instanceof _Float) return Number.isInteger(value.value) ? String(value.value) + ".0" : String(value.value);
    return String(_num(value));
}

function _field(value: unknown, key: string): unknown {
    if (value === null || typeof value !== "object" || Array.isArray(value)) {
        throw new TypeError("referenced value must be an object");
    }
    if (!Object.prototype.hasOwnProperty.call(value, key)) {
        throw new Error(`missing object key: ${key}`);
    }
    return _force((value as Record<string, unknown>)[key]);
}

function _boolean(value: unknown): boolean {
    if (typeof value !== "boolean") {
        throw new TypeError("condition must be a boolean");
    }
    return value;
}

function _equal(left: unknown, right: unknown): boolean {
    if (left instanceof _Float) left = left.value;
    if (right instanceof _Float) right = right.value;
    if (left === null || right === null) return left === right;
    const scalar = (value: unknown) => ["string", "boolean", "number"].includes(typeof value);
    if (!scalar(left) || !scalar(right)) {
        throw new TypeError("equality requires scalar values");
    }
    if (typeof left !== typeof right) {
        throw new TypeError("equality requires compatible scalar types");
    }
    return left === right;
}
"#;

    pub(in crate::mocking::code) const PY_RUNTIME: &str = r#"
def validate_input(value, schema, path="input"):
    if "anyOf" in schema:
        return None if value is None else validate_input(value, schema["anyOf"][0], path)
    kind = schema["type"]
    if kind == "object":
        if type(value) is not dict: raise TypeError(path + " must be an object")
        result = dict(value)
        for key, field in schema["properties"].items():
            if key not in value: raise KeyError(path + "." + key + " is required")
            result[key] = validate_input(value[key], field, path + "." + key)
        return result
    if kind == "array":
        if type(value) is not list: raise TypeError(path + " must be an array")
        return [validate_input(item, schema["items"], path + "[" + str(index) + "]") for index, item in enumerate(value)]
    if kind == "number": return _num(value)
    if kind == "string" and type(value) is str: return value
    if kind == "boolean" and type(value) is bool: return value
    raise TypeError(path + " must be a " + kind)


def checked_number(value): return _integer(value) if type(value) is int else _num(value)
def remainder(left, right): return _arithmetic("%", left, right)
def divide(left, right): return _arithmetic("/", left, right)


class Clock:
    """The clock a system keeps. It starts the first time a run reads it and runs on from there."""
    def __init__(self):
        self.started = None
        self.latest = None
        self.members = None
        self.origins = {}
        self.at = 0

    def enter(self, context, name, state):
        member = next(m for m in self.members if m["name"] == name)
        self.at = round(context.since(self) * 1_000_000_000)
        member.update(state=state, entered=self.at, pending=None)
        member.pop("delay", None)


# when a run begins: the time its caller gives, or the clock on the wall
def _instant(now):
    import datetime
    import time

    if now is None: return time.time()
    if isinstance(now, datetime.datetime): return now.timestamp()
    if type(now) is str: return datetime.datetime.fromisoformat(now.replace("Z", "+00:00")).timestamp()
    return _num(now)


# a value as it stands now, which later changes to where it was read from do not reach
def _snapshot(value):
    if isinstance(value, dict): return {key: _snapshot(item) for key, item in value.items()}
    if isinstance(value, list): return [_snapshot(item) for item in value]
    return value


# the state a graph of timers stands in once its clock has run this many seconds
def _standing(graphs, clock, context, name, offers=None):
    if clock.members is None:
        clock.members = [dict(g, state=g["start"], entered=0, pending=None) for g in graphs]
    members, origins, now = clock.members, clock.origins, clock.at
    initial = context.since(clock)
    elapsed = round(initial * 1_000_000_000)
    forever = float("inf")

    def windows(test, reset=()):
        if test is None: return [(0, forever)]
        if "constant" in test: return [(0, forever)] if test["constant"] else []
        if "negate" in test:
            gaps, first = [], 0
            for low, high in windows(test["negate"], reset):
                if first < low: gaps.append((first, low - 1))
                first = high + 1
            if first < forever: gaps.append((first, forever))
            return gaps
        if "either" in test:
            merged = []
            for low, high in sorted(pair for part in test["either"] for pair in windows(part, reset)):
                if merged and low <= merged[-1][1] + 1:
                    merged[-1] = (merged[-1][0], max(high, merged[-1][1]))
                else:
                    merged.append((low, high))
            return merged
        clock = test["clock"]
        if "minus" in test and test["minus"] not in reset:
            right = origins.get(test["minus"], 0)
            if clock in reset:
                return [(right, right)] if any(pair[0] == 0 for pair in test["ranges"]) else []
            difference = right - origins.get(clock, 0)
            holds = any(pair[0] <= difference and (len(pair) == 1 or difference <= pair[1]) for pair in test["ranges"])
            return [(0, forever)] if holds else []
        if clock in reset:
            return [(0, forever)] if any(pair[0] == 0 for pair in test["ranges"]) else []
        origin = origins.get(clock, 0)
        return [(origin + pair[0], origin + pair[1] if len(pair) == 2 else forever) for pair in test["ranges"]]

    def propose(member):
        table = member["states"]
        held = table[member["state"]]
        limit = next((end for start, end in windows(held.get("invariant")) if start <= now <= end), -1)
        if held.get("urgent"): limit = min(limit, member["entered"])
        if "delay" not in member:
            member["delay"] = context.sample("exponential", [1 / held["rate"]]) if "rate" in held else held.get("duration", 0)
        delay = member["delay"]
        ready = member["entered"] + round(delay * 1_000_000_000)
        moves = []
        pending = member["pending"]
        for edge in held["then"]:
            target = table[edge["to"]]
            fixed = round(target["after"] * 1_000_000_000) if "after" in target else None if "guard" in edge else ready
            reset = edge.get("reset", ())
            valid = windows(target.get("invariant"), reset)
            if reset:
                for peer in members:
                    if peer is member: continue
                    test = peer["states"][peer["state"]].get("invariant")
                    if test is None: continue
                    allowed = windows(test, reset)
                    valid = [(max(a, c), min(b, d)) for a, b in valid for c, d in allowed if a <= d and c <= b]
            for opens, closes in windows(edge.get("guard")):
                for first, last in valid:
                    low = max(now, ready, opens, first, fixed if fixed is not None else 0)
                    high = min(limit, closes, last, fixed if fixed is not None else forever)
                    if pending and pending[0] is edge and low <= pending[1] <= high:
                        return limit, pending
                    if low <= high: moves.append((edge, low, high))
        if not moves: return limit, None
        edge, low, high = moves[0 if len(moves) == 1 else int(_draw(context.random) * len(moves))]
        at = low if high == forever or low == high else low + int(_draw(context.random) * (high - low + 1))
        return limit, (edge, at)

    for _ in range(1000000):
        winner, at, deadline = None, forever, forever
        for member in members:
            limit, pending = propose(member)
            member["pending"] = pending
            if limit < deadline: deadline, blocked = limit, member
            if pending and pending[1] < at: winner, at = member, pending[1]
        if offers is not None and at > elapsed:
            earliest = max(now, elapsed)
            starts = []
            for offer in offers:
                valid = [(earliest, end) for start, end in windows(offer.get("invariant")) if start <= earliest <= end]
                for test in offer["tests"]:
                    allowed = windows(test)
                    valid = [(max(a, c), min(b, d)) for a, b in valid for c, d in allowed if a <= d and c <= b]
                starts.append(valid[0][0] if offer["active"] and valid else forever)
            when = min(starts)
            if when == at == forever:
                states = ", ".join(dict.fromkeys(offer["state"] for offer in offers))
                raise RuntimeError("no shared clock window for " + name + " at " + states)
            if when < at and when <= deadline:
                context.wait(when / 1_000_000_000 - initial)
                context.prepared = True
                context.available = [start == when for start in starts]
                return name
        if min(at, elapsed if offers is None else forever) > deadline:
            if blocked["states"][blocked["state"]].get("urgent"):
                raise RuntimeError("urgent state " + blocked["state"] + " cannot wait")
            raise RuntimeError(blocked["name"] + " cannot leave " + blocked["state"] + " before its invariant expires")
        if winner is None or (offers is None and at > elapsed):
            return next(m["state"] for m in members if m["name"] == name) if name else ""
        edge, now = winner["pending"]
        clock.at = now
        for key in edge.get("reset", ()): origins[key] = now
        del winner["delay"]
        winner.update(state=edge["to"], entered=now, pending=None)
    raise RuntimeError(name + " did not settle at " + ", ".join(m["state"] for m in members))


class ExecutionContext:
%traced
    def __init__(self, logger, random_source, now=None):
        self.logger, self.random = logger, random_source
%plain
    def __init__(self, random_source, now=None):
        self.random = random_source
%end
        self.current = None
        self.records = []
        self.prepared = False
        self.systems = None
        # seconds into the run, as the spans report it
        self.clock = 0.0
        # when the run began
        self.explicit = now is not None
        self.began = _instant(now)

    def configure(self, defaults, choices, supplied):
        import math
        def matches(default, value):
            if isinstance(default, dict):
                return isinstance(value, dict) and value.keys() == default.keys() and all(matches(d, value[k]) for k, d in default.items())
            if type(default) in (int, float):
                return type(value) in (int, float) and math.isfinite(value)
            return type(default) is type(value)
        if supplied is None: supplied = {}
        if not isinstance(supplied, dict): raise TypeError("parameters must be an object")
        for key, value in supplied.items():
            if key not in defaults or not matches(defaults[key], value) or (key in choices and value not in choices[key]):
                raise ValueError(f"invalid parameter {key}")
        self.parameters = {**defaults, **supplied}

    def system(self, name, default): return default if self.systems is None else self.systems.get(name, default)
    def parallel(self, lanes=None): return Parallel(self, lanes)
    # the time of day where the run has got to, in UTC
    def now(self):
        import datetime

        at = datetime.datetime.fromtimestamp(self.began + self.clock, datetime.timezone.utc)
        return at.isoformat(timespec="milliseconds").replace("+00:00", "Z")
    # the seconds the run has taken since a reading of its clock
    def elapsed(self, since): return round(self.clock - since, 3)
    # the seconds a system's clock has run, which starts when the first run reads it
    def since(self, clock):
        if self.explicit and clock.latest is not None and self.began < clock.latest:
            raise ValueError("now precedes the last run on this system. Use a fresh System() to replay.")
        if clock.started is None: clock.started = self.began
        clock.latest = max(self.began, clock.latest if clock.latest is not None else self.began)
        return (self.began - clock.started) + self.clock
    # the time a timer takes, drawn around a mean number of seconds
    def pause(self, mean): self.clock += _sample("exponential", [mean], self.random)
    # the time a timer takes when it is exact
    def synchronize(self, began, source, windows, urgent, states, delays, check=False):
        now = round((self.clock - began) * 1_000_000_000)
        ready = now + round(max(delays, default=0) * 1_000_000_000)
        limit = next((b[0] if b else float("inf") for a, *b in source if a <= now and (not b or now <= b[0])), -1)
        if urgent: limit = min(limit, now)
        for low, *end in windows:
            at = max(low, ready)
            if at <= limit and (not end or at <= end[0]):
                if not check: self.clock = began + at / 1_000_000_000
                return True
        if check: return False
        raise RuntimeError("no shared clock window for action at " + states)
    def wait(self, seconds): self.clock += max(_num(seconds), 0)
    def choose(self, options): return options[_pick(len(options), self.random)]
    def weighted_choice(self, options, weights): return _weighted(weights, [lambda value=value: value for value in options], self.random)
    def pick(self, count): return _pick(count, self.random)
    def chance(self, probability): return _chance(probability, self.random)
    def alphanumeric(self, length): return self.random_text("%alphabet", length)
    def random_text(self, alphabet, length): return _random_text(alphabet, length, self.random)
    def sample(self, distribution, parameters): return _sample(distribution, parameters, self.random)

    def trace(self, name, kind, key=None):
%traced
        span = Span(name, kind, self.current, self.logger, key)
%plain
        span = Span(name, kind, self.current, key)
%end
        span.context, span.parent = self, self.current
        self.records.append(span)
        return span

    def finish(self, output):
        indices = {span: index for index, span in enumerate(self.records)}
        rows = []
        for span in self.records:
            parent = span.parent
            while parent is not None and parent not in indices:
                parent = parent.parent
            rows.append({"name": span.name, "type": span.kind, "parent": indices.get(parent),
                         **{key: _value(value) for key, value in span.fields.items()}})
            if span.kind == "llm": rows[-1].update({key: _chat(rows[-1][key]) for key in ("input", "output") if key in rows[-1]})
        for span, row in zip(self.records, rows):
            row["start"], row["duration"] = span.start, span.lasts()
            # a scorer runs once its span is over
            if span.kind == "scorer" and row["parent"] is not None:
                row["start"] = rows[row["parent"]]["start"] + rows[row["parent"]]["duration"]
        return {"output": _value(output), "spans": rows}


class Parallel:
    """Branches that run at once in the time a run reports. Each begins where the first did, or when a lane is free."""
    def __init__(self, context, lanes=None):
        self.context, self.lanes = context, lanes
        self.began, self.ends = context.clock, []

    def done(self):
        self.ends.append(self.context.clock)
        behind = len(self.ends) - self.lanes if self.lanes else -1
        self.context.clock = self.ends[behind] if behind >= 0 else self.began

    def wait(self, count=None):
        if not self.ends: return
        ends = sorted(self.ends)
        self.context.clock = ends[-1] if count is None else ends[min(max(int(count), 1), len(ends)) - 1]
        # the span these ran in lasts through the slowest of them
        span = self.context.current
        if span is not None: span.latest = max(span.latest, ends[-1])


class Span:
%traced
    def __init__(self, name, kind, parent=None, logger=None, key=None):
%plain
    def __init__(self, name, kind, parent=None, key=None):
%end
        self.name, self.kind = name, kind
        self.parent, self.key = parent, key
        if parent is not None and key is not None: parent.children[key] = self
        self.fields, self.children = {}, {}
        self.start, self.took, self.latest = 0.0, None, 0.0
%traced
        self.opened = parent.opened if parent is not None else []
        self.span = parent.span if parent is not None else logger
        self.owns_span = self.span is not None
        self.ended = False
        if self.owns_span:
            self.span = start_trace(self.span, name, kind)
            self.opened.append(self)
%end

    def __enter__(self):
        if getattr(self, "context", None) is not None:
            self.context.current, self.start = self, self.context.clock
        return self
    def __exit__(self, kind, error, traceback):
%traced
        try:
            if error is not None: self.fail(error)
        finally:
            self.close()
            self.leave()
%plain
        self.leave()
%end
        return False

    def leave(self):
        context = getattr(self, "context", None)
        if context is None: return
        self.took = self.lasts()
        # a scorer runs beside the run and takes none of its time
        context.current, context.clock = self.parent, self.start if self.kind == "scorer" else self.start + self.took

    def lasts(self):
        if self.took is not None: return self.took
        return max(self.context.clock - self.start, self.latest - self.start, self.fields.get("duration", 0.1))

    def __getattr__(self, key):
        if key in ("input", "output", "expected", "error", "metadata", "metrics", "tags"):
            return _read(self, key)
        raise AttributeError(key)

    def invoke_result(self, request, call):
        self.log(input=request)
        reply = call()
        result = _value(_index(reply, "output"))
        self.log(output=result)
        error = _value(_index(reply, "error"))
        self.log(error=error)
        return {"error": error, "result": result}

    def invoke(self, request, call, **fields):
        self.log(input=request)
        result = _value(call())
        self.log(output=result)
        if "metadata" in fields: self.log(metadata=fields["metadata"])
        if "duration" in fields: self.log(duration=_duration(fields["duration"]))
        return result

    def log(self, **fields):
        fields = {key: _value(value) for key, value in fields.items()}
        self.fields.update(fields)
        usage = _model_usage(self.kind, self.fields)
        if usage is not None: self.fields["metrics"] = fields["metrics"] = usage
        if self.kind == "llm": fields = {key: _chat(value) if key in ("input", "output") else value for key, value in fields.items()}
        for key in ("metadata", "metrics"):
            if key in fields and not isinstance(fields[key], dict): raise TypeError(key + " must be an object")
        if "tags" in fields and (not isinstance(fields["tags"], list) or any(type(tag) is not str for tag in fields["tags"])): raise TypeError("tags must be strings")
%traced
        if self.owns_span and not self.ended:
            log_trace(self.span, {k: v for k, v in fields.items() if k != "duration"})

    def fail(self, error):
        if self.owns_span and not self.ended: log_trace(self.span, {"error": str(error)})

    def close(self):
        if self.owns_span and not self.ended:
            self.ended = True
            end_trace(self.span)

    def close_all(self):
        for scope in reversed(self.opened): scope.close()
%end



def _force(value):
    return value() if callable(value) else value


# A model call reports its messages as a chat API takes them: whatever else the agent keeps on a
# message stays with the agent.
def _chat(value):
    keys = ("role", "content", "name", "tool_calls", "tool_call_id")
    def message(item):
        if isinstance(item, dict) and type(item.get("role")) is str: return {key: item[key] for key in item if key in keys}
        return item
    return [message(item) for item in value] if isinstance(value, list) else message(value)


# What a model call reports besides its counts, where the step logged neither: how much of the prompt
# was read from a cache, and how long the first token took.
def _model_usage(kind, fields):
    metrics = fields.get("metrics")
    if kind != "llm" or not isinstance(metrics, dict): return None
    usage = dict(metrics)
    prompt, completion, duration = usage.get("prompt_tokens"), usage.get("completion_tokens"), fields.get("duration")
    if "prompt_cached_tokens" not in usage and type(prompt) is int:
        # the system messages a prompt opens with are the part a provider caches
        messages = fields.get("input")
        messages = [item if isinstance(item, dict) else {} for item in messages] if isinstance(messages, list) else []
        sizes = [len(item["content"]) if isinstance(item.get("content"), str) else 0 for item in messages]
        lead = 0
        for item, size in zip(messages, sizes):
            if item.get("role") != "system": break
            lead += size
        usage["prompt_cached_tokens"] = prompt * lead // sum(sizes) if lead else 0
    if "time_to_first_token" not in usage and type(completion) is int and type(duration) in (int, float):
        # the first token takes most of a short reply and little of a long one
        share = min(max(12 / (12 + completion), 0.08), 0.9)
        usage["time_to_first_token"] = int(duration * share * 1000 + 0.5) / 1000
    return usage

def _value(value):
    value = _force(value)
    if isinstance(value, dict): return {key: _value(item) for key, item in value.items()}
    if isinstance(value, list): return [_value(item) for item in value]
    return value


def _read(scope, key):
%traced
    try:
        value = _force(scope.fields.get(key))
        return value
    except Exception as error:
        scope.fail(error)
        raise
%plain
    return _force(scope.fields.get(key))
%end


def _child(scope, key):
    return _force(scope.children.get(key))


def _at(scope, read):
    return None if scope is None else read(scope)


def _duration(value):
    value = _num(value)
    if value <= 0: raise ValueError("duration must be positive")
    return value


def _split_pick(branches, random_source):
    weights = []
    for branch in branches:
        values = [_num(value) for value in branch]
        if any(not _math.isfinite(value) or value < 0 or value != values[0] for value in values):
            raise ValueError("weighted branch weights must agree and be finite nonnegative numbers")
        weights.append(values[0] if values else 0)
    scale = max(weights, default=0)
    if scale == 0: return -1
    draw = random_source() * sum(weight / scale for weight in weights)
    pick = -1
    for index, weight in enumerate(weights):
        if weight > 0:
            pick = index
            draw -= weight / scale
            if draw < 0: break
    return pick


def _collect_items(items, body, violation):
    items = _value(items)
    if not isinstance(items, list): raise TypeError("each needs a list")
    if items and violation: raise ValueError(violation)
    return [value for i, item in enumerate(items) for value in _value(body(item, i, len(items)))]


def _repeat_items(limit, body, guard):
    history = []
    for _ in range(limit + 1):
        value = _value(body(history, None))
        again = _value(guard(history, value))
        if type(again) is not bool: raise TypeError("loop guard must be boolean")
        history.append({"gives": value})
        if not again: return [entry["gives"] for entry in history]
    raise ValueError("loop exceeded max_traversals")

def _fold_items(items, initial, combine):
    values = _value(items)
    return [*values, _fold(values, initial, combine)]


def _fold(items, initial, combine):
    value = _value(initial)
    for item in _value(items):
        value = _value(combine(value, item))
    return value


def _emissions(kind, inputs, order, rounds, keys, count):
    total = 1 if rounds is None else _count(rounds)
    def spread(value, shared):
        value = _value(value)
        if rounds is None or shared: return [value] * total
        if not isinstance(value, list) or len(value) != total: raise ValueError("join arrivals do not match their iterations")
        return value
    rows = []
    for item in inputs:
        arrived = [True] * total if item["arrived"] is None else [value is True for value in spread(item["arrived"], False)]
        rows.append((_value(item["edge"]), arrived, spread(item["value"], item["shared"] or item["value"] is None)))
    keys = None if keys is None else spread(keys, False)
    count = 0 if count is None else _count(count)
    groups, emissions = [], []
    def group(key):
        for found in groups:
            if type(found["key"]) is type(key) and found["key"] == key: return found
        groups.append({"key": key, "queues": [[] for _ in rows], "seen": [], "emitted": False})
        return groups[-1]
    if keys is None: group(None)
    for turn in range(total):
        for position in order:
            edge, arrived, values = rows[position]
            if not arrived[turn]: continue
            arrival = {"edge": edge, "value": values[turn]}
            found = group(None if keys is None else keys[turn])
            if kind == "multimerge":
                emissions.append([arrival])
            elif kind == "discriminator":
                if found["emitted"]: continue
                emissions.append([arrival])
            elif kind == "synchronize":
                found["queues"][position].append(arrival)
                if not all(found["queues"]): continue
                emissions.append([queue.pop(0) for queue in found["queues"]])
            elif kind == "partial":
                if found["emitted"]: continue
                if all(seen != position for seen, _ in found["seen"]): found["seen"].append((position, arrival))
                if len(found["seen"]) < count: continue
                emissions.append([item for _, item in sorted(found["seen"], key=lambda seen: seen[0])])
            else:
                found["seen"].append((position, arrival))
                continue
            found["emitted"] = True
    for found in groups:
        if kind == "synchronize" and (not found["emitted"] or any(found["queues"])):
            raise ValueError("synchronize group closed with a missing listed input")
        if kind == "partial" and not found["emitted"]:
            raise ValueError("partial join closed without enough distinct inputs")
        if kind == "reduce": emissions.append([item for _, item in found["seen"]])
    return emissions


def _firings(rule, arrivals, inputs, count, keyed, in_order):
    count = 0 if count is None else _count(count)
    groups, firings = [], []
    def group(key):
        for found in groups:
            if type(found["key"]) is type(key) and found["key"] == key: return found
        groups.append({"key": key, "queues": [[] for _ in range(inputs)], "seen": [], "emitted": False})
        return groups[-1]
    if not keyed: group(None)
    for item in _value(arrivals):
        position = item["input"]
        arrival = {"edge": item["edge"], "value": item["value"]}
        found = group(item["key"] if keyed else None)
        if rule == "each":
            firings.append([arrival])
        elif rule == "discriminator":
            if found["emitted"]: continue
            firings.append([arrival])
        elif rule == "every":
            found["queues"][position].append(arrival)
            if not all(found["queues"]): continue
            firings.append([queue.pop(0) for queue in found["queues"]])
        elif rule == "count":
            if found["emitted"]: continue
            if all(seen != position for seen, _ in found["seen"]): found["seen"].append((position, arrival))
            if len(found["seen"]) < count: continue
            firings.append([item for _, item in sorted(found["seen"], key=lambda seen: seen[0])])
        else:
            found["seen"].append((position, arrival))
            continue
        found["emitted"] = True
    for found in groups:
        if rule == "every" and (not found["emitted"] or any(found["queues"])):
            raise ValueError("synchronize group closed with a missing listed input")
        if rule == "count" and not found["emitted"]:
            raise ValueError("partial join closed without enough distinct inputs")
        if rule == "fold":
            seen = found["seen"] if in_order else sorted(found["seen"], key=lambda seen: seen[0])
            firings.append([item for _, item in seen])
    return firings


def _require_arrivals(ready):
    if ready is not True: raise ValueError("synchronize group closed with a missing listed input")
    return 1


def _score_span(span, parent, name, score, reason, evidence):
    score = _num(score)
    if not 0 <= score <= 1: raise ValueError("score must be between zero and one")
    if reason is not None and not isinstance(reason, str): raise TypeError("scorer reason must be a string")
    values = {key: _value(parent.fields[key]) for key in ("input", "output", "expected", "metadata") if key in parent.fields}
    fields = {"input": values, "output": {"score": score}, "scores": {name: score}}
    if reason is not None: fields["metadata"] = {"reason": reason}
    if evidence is not None: fields.setdefault("metadata", {})["evidence"] = _value(evidence)
    span.log(**fields)
    parent.log(scores={**parent.fields.get("scores", {}), name: score})


def _agent_result(details, output):
    details["output"] = _value(output)
    return details

def _details(root):
    spans = []
    def visit(scope, parent, start):
%traced
        try:
            fields = {key: _value(_read(scope, key)) for key in scope.fields}
        except Exception as error:
            scope.fail(error)
            raise
%plain
        fields = {key: _value(_read(scope, key)) for key in scope.fields}
%end
        scope.log(**fields)
        if "metrics" in fields: fields["metrics"] = scope.fields["metrics"]
        for key in ("metadata", "metrics"):
            if key in fields and not isinstance(fields[key], dict): raise TypeError(key + " must be an object")
        if "tags" in fields and (not isinstance(fields["tags"], list) or any(type(tag) is not str for tag in fields["tags"])):
            raise TypeError("tags must be strings")
        index = len(spans)
        span = {"name": scope.name, "type": scope.kind, "parent": parent, **fields, "start": start}
        spans.append(span)
        children_duration = 0.0
        for child in scope.children.values():
            children_duration += visit(_force(child), index, start + children_duration)
        span["duration"] = max(fields.get("duration", 0.1), children_duration)
%traced
        scope.close()
        return span["duration"]
    try:
        visit(root, None, 0.0)
        return {"output": _value(_read(root, "output")), "spans": spans}
    except Exception as error:
        root.fail(error)
        raise
    finally:
        root.close_all()
%plain
        return span["duration"]
    visit(root, None, 0.0)
    return {"output": _value(_read(root, "output")), "spans": spans}
%end
"#;

    pub(in crate::mocking::code) const TS_RUNTIME: &str = r#"
function validate_input(value: unknown, schema: any, path = "input"): any {
    if (schema.anyOf) return value === null ? null : validate_input(value, schema.anyOf[0], path);
    if (schema.type === "object") {
        if (value === null || typeof value !== "object" || Array.isArray(value)) throw new TypeError(path + " must be an object");
        const result: Record<string, unknown> = {...value};
        for (const [key, field] of Object.entries(schema.properties)) {
            if (!Object.prototype.hasOwnProperty.call(value, key)) throw new Error(path + "." + key + " is required");
            result[key] = validate_input((value as Record<string, unknown>)[key], field, path + "." + key);
        }
        return result;
    }
    if (schema.type === "array") {
        if (!Array.isArray(value)) throw new TypeError(path + " must be an array");
        return value.map((item, index) => validate_input(item, schema.items, path + "[" + index + "]"));
    }
    if (schema.type === "number") return _num(value);
    if (typeof value === schema.type) return value;
    throw new TypeError(path + " must be a " + schema.type);
}
function checked_number(value: number): number { return _num(value); }
function remainder(left: unknown, right: unknown): number { return _arithmetic("%", left, right); }
function divide(left: unknown, right: unknown): number { return _arithmetic("/", left, right); }

// The clock a system keeps. It starts the first time a run reads it and runs on from there.
class Clock {
    started: number | null = null;
    latest = -Infinity;
    members?: TimingMember[];
    origins = new Map<string, number>();
    at = 0;

    enter(context: ExecutionContext, name: string, state: string): void {
        const member = this.members!.find(m => m.name === name)!;
        this.at = Math.round(context.since(this) * 1e9);
        member.state = state;
        member.entered = this.at;
        member.pending = member.delay = undefined;
    }
}

// when a run begins: the time its caller gives, or the clock on the wall
function _instant(now: Date | string | number | null): number {
    if (now === null) return Date.now();
    const at = now instanceof Date ? now.getTime() : typeof now === "string" ? Date.parse(now) : now;
    if (!Number.isFinite(at)) throw new RangeError("now must be a time");
    return at;
}

// a value as it stands now, which later changes to where it was read from do not reach
function _snapshot<T>(value: T): T {
    if (value instanceof _Float) return new _Float(value.value) as T;
    if (Array.isArray(value)) return value.map(_snapshot) as T;
    if (value !== null && typeof value === "object") {
        return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, _snapshot(item)])) as T;
    }
    return value;
}

type ClockCondition = {
    clock?: string, minus?: string, ranges?: number[][], constant?: boolean,
    negate?: ClockCondition, either?: ClockCondition[]
};
type ClockEdge = {to: string, guard?: ClockCondition, reset?: string[]};

type TimingGraph = {name: string, start: string, states: Record<string, {
    after?: number, duration?: number, rate?: number, urgent?: boolean, invariant?: ClockCondition, then: ClockEdge[]
}>};
type Proposal = {edge: ClockEdge, at: number};

type Offer = {state: string, active: boolean, tests: ClockCondition[], invariant?: ClockCondition};
type TimingMember = TimingGraph & {state: string, entered: number, pending?: Proposal, delay?: number};
function _standing(graphs: TimingGraph[], clock: Clock, context: ExecutionContext, name: string, offers?: Offer[]): string {
    clock.members ??= graphs.map(g => ({...g, state: g.start, entered: 0}));
    const members = clock.members, origins = clock.origins;
    let now = clock.at;
    const initial = context.since(clock);
    const elapsed = Math.round(initial * 1e9);
    function windows(test?: ClockCondition, reset: string[] = []): [number, number][] {
        if (!test) return [[0, Infinity]];
        if (test.constant !== undefined) return test.constant ? [[0, Infinity]] : [];
        if (test.negate) {
            const gaps: [number, number][] = [];
            let first = 0;
            for (const [low, high] of windows(test.negate, reset)) {
                if (first < low) gaps.push([first, low - 1]);
                first = high + 1;
            }
            if (first < Infinity) gaps.push([first, Infinity]);
            return gaps;
        }
        if (test.either) {
            const merged: [number, number][] = [];
            const parts = test.either.flatMap(part => windows(part, reset)).sort((a, b) => a[0] - b[0]);
            for (const [low, high] of parts) {
                const last = merged[merged.length - 1];
                if (last && low <= last[1] + 1) last[1] = Math.max(last[1], high);
                else merged.push([low, high]);
            }
            return merged;
        }
        const clock = test.clock!, ranges = test.ranges!;
        if (test.minus !== undefined && !reset.includes(test.minus)) {
            const right = origins.get(test.minus) ?? 0;
            if (reset.includes(clock)) return ranges.some(([low]) => low === 0) ? [[right, right]] : [];
            const difference = right - (origins.get(clock) ?? 0);
            return ranges.some(([low, high = Infinity]) => low <= difference && difference <= high) ? [[0, Infinity]] : [];
        }
        if (reset.includes(clock)) return ranges.some(([low]) => low === 0) ? [[0, Infinity]] : [];
        const origin = origins.get(clock) ?? 0;
        return ranges.map(([low, high = Infinity]) => [origin + low, origin + high]);
    }
    function propose(member: TimingMember): [number, Proposal?] {
        const held = member.states[member.state];
        let limit = windows(held.invariant).find(([a, b]) => a <= now && now <= b)?.[1] ?? -1;
        if (held.urgent) limit = Math.min(limit, member.entered);
        member.delay ??= _num(held.duration ?? (held.rate === undefined ? 0 : context.sample("exponential", [1 / _num(held.rate)])));
        const ready = member.entered + Math.round(member.delay * 1e9);
        const moves: [ClockEdge, number, number][] = [];
        const pending = member.pending;
        for (const edge of held.then) {
            const target = member.states[edge.to];
            const fixed = target.after === undefined ? (edge.guard ? undefined : ready) : Math.round(_num(target.after) * 1e9);
            let valid = windows(target.invariant, edge.reset);
            if (edge.reset?.length) {
                for (const peer of members) {
                    if (peer === member) continue;
                    const test = peer.states[peer.state].invariant;
                    if (!test) continue;
                    const allowed = windows(test, edge.reset);
                    valid = valid.flatMap(([a, b]) => allowed.filter(([c, d]) => a <= d && c <= b)
                        .map(([c, d]): [number, number] => [Math.max(a, c), Math.min(b, d)]));
                }
            }
            for (const [opens, closes] of windows(edge.guard)) {
                for (const [first, last] of valid) {
                    const low = Math.max(now, ready, opens, first, fixed ?? 0);
                    const high = Math.min(limit, closes, last, fixed ?? Infinity);
                    if (pending?.edge === edge && low <= pending.at && pending.at <= high) return [limit, pending];
                    if (low <= high) moves.push([edge, low, high]);
                }
            }
        }
        if (!moves.length) return [limit];
        const [edge, low, high] = moves[moves.length === 1 ? 0 : Math.floor(_draw(context.random) * moves.length)];
        const at = high === Infinity || low === high ? low : low + Math.floor(_draw(context.random) * (high - low + 1));
        return [limit, {edge, at}];
    }
    for (let i = 0; i < 1000000; i++) {
        let winner: TimingMember | undefined, blocked: TimingMember | undefined;
        let at = Infinity, deadline = Infinity;
        for (const member of members) {
            const [limit, pending] = propose(member);
            member.pending = pending;
            if (limit < deadline) { deadline = limit; blocked = member; }
            if (pending && pending.at < at) { winner = member; at = pending.at; }
        }
        if (offers && context && at > elapsed) {
            const earliest = Math.max(now, elapsed);
            const starts = offers.map(offer => {
                if (!offer.active) return Infinity;
                const end = windows(offer.invariant).find(([a, b]) => a <= earliest && earliest <= b)?.[1];
                if (end === undefined) return Infinity;
                let valid: [number, number][] = [[earliest, end]];
                for (const test of offer.tests) {
                    const allowed = windows(test);
                    valid = valid.flatMap(([a, b]) => allowed.filter(([c, d]) => a <= d && c <= b)
                        .map(([c, d]): [number, number] => [Math.max(a, c), Math.min(b, d)]));
                }
                return valid[0]?.[0] ?? Infinity;
            });
            const when = Math.min(...starts);
            if (when === Infinity && at === Infinity) {
                const states = [...new Set(offers.map(offer => offer.state))].join(", ");
                throw new RangeError("no shared clock window for " + name + " at " + states);
            }
            if (when < at && when <= deadline) {
                context.wait(when / 1e9 - initial);
                context.prepared = true;
                context.available = starts.map(start => start === when);
                return name;
            }
        }
        if (blocked && Math.min(at, offers ? Infinity : elapsed) > deadline) {
            if (blocked.states[blocked.state].urgent) throw new RangeError("urgent state " + blocked.state + " cannot wait");
            throw new RangeError(blocked.name + " cannot leave " + blocked.state + " before its invariant expires");
        }
        if (!winner || (!offers && at > elapsed)) return name ? members.find(m => m.name === name)!.state : "";
        const edge = winner.pending!.edge;
        now = at;
        for (const clock of edge.reset ?? []) origins.set(clock, now);
        winner.state = edge.to;
        winner.entered = now;
        clock.at = now;
        winner.delay = undefined;
        winner.pending = undefined;
    }
    throw new RangeError(name + " did not settle at " + members.map(m => m.state).join(", "));
}

class ExecutionContext {
    parameters: Record<string, unknown> = {};
    configure(defaults: Record<string, unknown>, choices: Record<string, string[]>, supplied: Record<string, unknown> | null): void {
        function matches(expected: unknown, value: unknown): boolean {
            if (typeof expected === "number") return Number.isFinite(value);
            if (expected === null || typeof expected !== "object") return typeof expected === typeof value;
            if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
            return Object.keys(expected).length === Object.keys(value).length && Object.entries(expected).every(([key, item]) =>
                Object.hasOwn(value, key) && matches(item, (value as Record<string, unknown>)[key]));
        }
        if (typeof supplied !== "object" || Array.isArray(supplied)) throw new TypeError("parameters must be an object");
        for (const [key, value] of Object.entries(supplied ?? {})) {
            if (!Object.hasOwn(defaults, key) || !matches(defaults[key], value) ||
                (Object.hasOwn(choices, key) && !choices[key].includes(value as string))) throw new Error("invalid parameter " + key);
        }
        this.parameters = {...defaults, ...supplied};
    }
    systems: Record<string, unknown> = {};
    system<T>(name: string, fallback: T): T { return Object.hasOwn(this.systems, name) ? this.systems[name] as T : fallback; }
    explicit: boolean;
    available: boolean[] = [];
    prepared = false;
    current: Span | null = null;
    records: Span[] = [];
    // seconds into the run, as the spans report it
    clock = 0;
    parallel(lanes: number | null = null): Parallel { return new Parallel(this, lanes); }
    // when the run began, in milliseconds
    began: number;
    // the time of day where the run has got to, in UTC
    now(): string { return new Date(this.began + this.clock * 1000).toISOString(); }
    // the seconds the run has taken since a reading of its clock
    elapsed(since: number): number { return _float(Math.round((this.clock - since) * 1000) / 1000); }
    // the seconds a system's clock has run, which starts when the first run reads it
    since(clock: Clock): number {
        if (this.explicit && this.began < clock.latest) {
            throw new RangeError("now precedes the last run on this system. Use a fresh System() to replay.");
        }
        clock.latest = Math.max(this.began, clock.latest);
        clock.started ??= this.began;
        return (this.began - clock.started) / 1000 + this.clock;
    }
    // the time a timer takes, drawn around a mean number of seconds
    pause(mean: number): void { this.clock += _num(_sample("exponential", [mean], this.random)); }
    // the time a timer takes when it is exact
    synchronize(began: number, source: number[][], windows: number[][], urgent: boolean, states: string, delays: unknown[], check = false): boolean {
        const now = Math.round((this.clock - began) * 1e9);
        const ready = now + Math.round(Math.max(0, ...delays.map(value => _num(value))) * 1e9);
        const current = source.find(([a, b = Infinity]) => a <= now && now <= b);
        const limit = current ? Math.min(current[1] ?? Infinity, urgent ? now : Infinity) : -1;
        for (const [low, end = Infinity] of windows) {
            const at = Math.max(low, ready);
            if (at <= Math.min(limit, end)) {
                if (!check) this.clock = began + at / 1e9;
                return true;
            }
        }
        if (check) return false;
        throw new RangeError("no shared clock window for action at " + states);
    }
    wait(seconds: unknown): void { this.clock += Math.max(_num(seconds), 0); }
%traced
    logger: any;
    random: () => number;
    constructor(logger: any, random: () => number, now: Date | string | number | null = null) { this.logger = logger; this.random = random; this.explicit = now !== null; this.began = _instant(now); }
%plain
    random: () => number;
    constructor(random: () => number, now: Date | string | number | null = null) { this.random = random; this.explicit = now !== null; this.began = _instant(now); }
%end
    choose<T>(options: T[]): T { return options[_pick(options.length, this.random)]; }
    weightedChoice<T>(options: T[], weights: number[]): T { return _weighted(weights, options.map(value => () => value), this.random) as T; }
    pick(count: number): number { return _pick(count, this.random); }
    chance(probability: number): boolean { return _chance(probability, this.random); }
    alphanumeric(length: number): string { return this.randomText("%alphabet", length); }
    randomText(alphabet: string, length: number): string { return _random_text(alphabet, length, this.random); }
    sample(distribution: string, parameters: number[]): number { return _sample(distribution, parameters, this.random); }
    trace(name: string, kind: string, key: string | null = null): Span {
%traced
        const span = new Span(name, kind, this.current, this.logger, key);
%plain
        const span = new Span(name, kind, this.current, key);
%end
        span.context = this; span.parent = this.current;
        this.records.push(span);
        return span;
    }
    finish(output: unknown): {output: unknown, spans: Record<string, any>[]} {
        const indices = new Map(this.records.map((span, index) => [span, index]));
        const rows: Record<string, any>[] = this.records.map(span => {
            let parent = span.parent;
            while (parent !== null && !indices.has(parent)) parent = parent.parent;
            const told = (key: string, value: unknown) => span.kind === "llm" && (key === "input" || key === "output") ? _chat(value) : value;
            return {name: span.name, type: span.kind, parent: parent === null ? null : indices.get(parent),
                ...Object.fromEntries(Object.entries(span.fields).map(([key, value]) => [key, told(key, _serialize(value))]))};
        });
        this.records.forEach((span, index) => {
            const row = rows[index]; row.start = span.start; row.duration = span.lasts();
            // a scorer runs once its span is over
            if (span.kind === "scorer" && row.parent !== null) row.start = rows[row.parent].start + rows[row.parent].duration;
        });
        return {output: _serialize(output), spans: rows};
    }
}

// Branches that run at once in the time a run reports. Each begins where the first did, or when a lane is free.
class Parallel {
    context: ExecutionContext;
    lanes: number | null;
    began: number;
    ends: number[] = [];
    constructor(context: ExecutionContext, lanes: number | null = null) { this.context = context; this.lanes = lanes; this.began = context.clock; }
    done(): void {
        this.ends.push(this.context.clock);
        const behind = this.lanes ? this.ends.length - this.lanes : -1;
        this.context.clock = behind >= 0 ? this.ends[behind] : this.began;
    }
    wait(count: unknown = null): void {
        if (this.ends.length === 0) return;
        const ends = [...this.ends].sort((left, right) => left - right);
        const last = ends[ends.length - 1];
        this.context.clock = count === null ? last : ends[Math.min(Math.max(Math.trunc(Number(count)), 1), ends.length) - 1];
        // the span these ran in lasts through the slowest of them
        const span = this.context.current;
        if (span !== null) span.latest = Math.max(span.latest, last);
    }
}

class Span {
    context: ExecutionContext | null = null;
    key: string | null = null;
    parent: Span | null = null;
    fields: Record<string, unknown> = Object.create(null);
    children: Record<string, Span | (() => Span)> = Object.create(null);
    name: string;
    kind: string;
    start = 0;
    took: number | null = null;
    latest = 0;
    enter(): void { if (this.context !== null) { this.context.current = this; this.start = this.context.clock; } }
    leave(): void {
        if (this.context === null) return;
        this.took = this.lasts();
        // a scorer runs beside the run and takes none of its time
        this.context.current = this.parent; this.context.clock = this.kind === "scorer" ? this.start : this.start + this.took;
    }
    lasts(): number {
        if (this.took !== null) return this.took;
        const own = this.fields.duration == null ? 0.1 : _num(this.fields.duration);
        return Math.max((this.context?.clock ?? this.start) - this.start, this.latest - this.start, own);
    }
%traced
    span: any;
    ownsSpan: boolean;
    ended = false;
    opened: Span[];
    constructor(name: string, kind: string, parent: Span | null = null, logger: any = null, key: string | null = null) {
        this.name = name; this.kind = kind; this.parent = parent; this.key = key;
        if (parent !== null && key !== null) parent.children[key] = this;
        this.span = parent?.span ?? logger;
        this.opened = parent?.opened ?? [];
        this.ownsSpan = this.span != null;
        if (this.ownsSpan) {
            this.span = startTrace(this.span, name, kind);
            this.opened.push(this);
        }
    }
    run<T>(work: (span: Span) => T): T {
        this.enter();
        try {return work(this);} catch(error) {this.fail(error);throw error;} finally {
            this.close(); this.leave();
        }
    }
%plain
    constructor(name: string, kind: string, parent: Span | null = null, key: string | null = null) {
        this.name = name; this.kind = kind; this.parent = parent; this.key = key;
        if (parent !== null && key !== null) parent.children[key] = this;
    }
    run<T>(work: (span: Span) => T): T {
        this.enter();
        try {return work(this);} finally {
            this.leave();
        }
    }
%end
    get input(): any {return _read(this,"input");}
    get output(): any {return _read(this,"output");}
    get expected(): any {return _read(this,"expected");}
    get error(): any {return _read(this,"error");}
    get metadata(): any {return _read(this,"metadata");}
    get metrics(): any {return _read(this,"metrics");}
    get tags(): any {return _read(this,"tags");}
    invokeResult<T, E>(request: unknown, call: () => {output: T, error: E}): {error: E, result: T} {
        this.log({input: request});
        const reply = call();
        const result = _value(_index(reply, "output"));
        this.log({output: result});
        const error = _value(_index(reply, "error"));
        this.log({error});
        return {error, result};
    }
    invoke<T>(request: unknown, call: () => T, fields: {metadata?: Record<string, unknown>, duration?: unknown} = {}): T {
        this.log({input: request});
        const result = _value(call());
        this.log({output: result});
        if ("metadata" in fields) this.log({metadata: fields.metadata});
        if ("duration" in fields) this.log({duration: _duration(fields.duration)});
        return result;
    }
    log(fields: Record<string, any>): void {
        fields = Object.fromEntries(Object.entries(fields).map(([key, value]) => [key, _value(value)]));
        Object.assign(this.fields, fields);
        const usage = _modelUsage(this.kind, this.fields);
        if (usage !== null) this.fields.metrics = fields.metrics = usage;
        if (this.kind === "llm") fields = Object.fromEntries(Object.entries(fields).map(([key, value]) => [key, key === "input" || key === "output" ? _chat(value) : value]));
        for(const key of ["metadata", "metrics"]) if(key in fields && (fields[key]===null || typeof fields[key]!=="object" || Array.isArray(fields[key]))) throw new TypeError(key+" must be an object");
        if("tags" in fields && (!Array.isArray(fields.tags) || fields.tags.some((tag:unknown)=>typeof tag!=="string"))) throw new TypeError("tags must be strings");
%traced
        if (this.ownsSpan && !this.ended) logTrace(this.span, _serialize(Object.fromEntries(Object.entries(fields).filter(([key])=>key!=="duration"))));
    }
    fail(error: unknown): void {if(this.ownsSpan && !this.ended) logTrace(this.span, {error: error instanceof Error ? error.message : String(error)});}
    close(): void {if(this.ownsSpan && !this.ended){this.ended=true; endTrace(this.span);}}
    closeAll(): void {for(const scope of [...this.opened].reverse())scope.close();}
%plain
    }
%end
}
function _force(value: unknown): any { return typeof value === "function" ? value() : value; }
// A model call reports its messages as a chat API takes them: whatever else the agent keeps on a
// message stays with the agent.
function _chat(value: unknown): unknown {
    const keys = ["role", "content", "name", "tool_calls", "tool_call_id"];
    const message = (item: any) => item !== null && typeof item === "object" && !Array.isArray(item) && typeof item.role === "string"
        ? Object.fromEntries(Object.entries(item).filter(([key]) => keys.includes(key))) : item;
    return Array.isArray(value) ? value.map(message) : message(value);
}
// What a model call reports besides its counts, where the step logged neither: how much of the prompt
// was read from a cache, and how long the first token took.
function _modelUsage(kind: string, fields: Record<string, any>): Record<string, any> | null {
    const metrics = fields.metrics;
    if (kind !== "llm" || metrics === null || typeof metrics !== "object" || Array.isArray(metrics)) return null;
    const usage: Record<string, any> = {...metrics};
    if (!("prompt_cached_tokens" in usage) && Number.isInteger(usage.prompt_tokens)) {
        // the system messages a prompt opens with are the part a provider caches
        const messages: any[] = (Array.isArray(fields.input) ? fields.input : []).map((item: any) => item !== null && typeof item === "object" ? item : {});
        const sizes = messages.map(item => typeof item.content === "string" ? Array.from(item.content).length : 0);
        let lead = 0;
        for (let index = 0; index < messages.length && messages[index].role === "system"; index++) lead += sizes[index];
        usage.prompt_cached_tokens = lead ? Math.floor(usage.prompt_tokens * lead / sizes.reduce((sum, size) => sum + size, 0)) : 0;
    }
    if (!("time_to_first_token" in usage) && Number.isInteger(usage.completion_tokens) && typeof fields.duration === "number") {
        // the first token takes most of a short reply and little of a long one
        const share = Math.min(Math.max(12 / (12 + usage.completion_tokens), 0.08), 0.9);
        usage.time_to_first_token = Math.floor(fields.duration * share * 1000 + 0.5) / 1000;
    }
    return usage;
}

function _value(value: unknown): any {
    value = _force(value);
    if (value instanceof _Float) return value;
    if (Array.isArray(value)) return value.map(_value);
    if (value !== null && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, _value(item)]));
    return value;
}
function _serialize(value: unknown): any {
    value = _force(value);
    if (value instanceof _Float) return value.value;
    if (Array.isArray(value)) return value.map(_serialize);
    if (value !== null && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, _serialize(item)]));
    return value;
}
function _read(scope: Span, key: string): any {
%traced
    try {return _force(scope.fields[key] ?? null);} catch(error) {scope.fail(error); throw error;}
%plain
    return _force(scope.fields[key] ?? null);
%end
}
function _child(scope: Span | null, key: string): Span | null { return scope === null ? null : (_force(scope.children[key]) ?? null); }
function _at(scope: Span | null, read: (scope: Span) => unknown): unknown { return scope === null ? null : read(scope); }
function _duration(value: unknown): number {
    const number = _num(value);
    if (number <= 0) throw new RangeError("duration must be positive");
    return number;
}
function _split_pick(branches: unknown[][], randomSource: () => number): number {
    const weights = branches.map(branch => {
        const values = branch.map(_num)
        if (values.some(value => !Number.isFinite(value) || value < 0 || value !== values[0])) {
            throw new Error("weighted branch weights must agree and be finite nonnegative numbers")
        }
        return values[0] ?? 0
    })
    const scale = weights.reduce((maximum, weight) => Math.max(maximum, weight), 0)
    if (scale === 0) return -1
    let draw = randomSource() * weights.reduce((total, weight) => total + weight / scale, 0)
    let pick = -1
    for (let index = 0; index < weights.length; index++) {
        if (weights[index] > 0) {
            pick = index
            draw -= weights[index] / scale
            if (draw < 0) break
        }
    }
    return pick
}

function _collect_items(items: unknown, body: (item: any, index: number, count: number) => unknown, violation: string): unknown[] {
    const values = _value(items)
    if (!Array.isArray(values)) throw new TypeError("each needs a list")
    if (values.length && violation) throw new Error(violation)
    return values.flatMap((item, index) => _value(body(item, index, values.length)) as unknown[])
}

function _repeat_items(limit: any, body: (history: any[], current: any) => any, guard: (history: any[], current: any) => any): any[] {
    const history: any[] = []
    for (let i = 0; i <= limit; i++) {
        const value = _value(body(history, null))
        const again = _value(guard(history, value))
        if (typeof again !== "boolean") throw new TypeError("loop guard must be boolean")
        history.push({gives: value})
        if (!again) return history.map(entry => entry.gives)
    }
    throw new Error("loop exceeded max_traversals")
}

function _fold_items(items: unknown, initial: unknown, combine: (accumulator: any, arrival: any) => unknown): unknown[] {
    const values = _value(items)
    return [...values, _fold(values, initial, combine)]
}

function _fold(items: unknown, initial: unknown, combine: (accumulator: any, arrival: any) => unknown): unknown {
    let value = _value(initial)
    for (const item of _value(items) as unknown[]) value = _value(combine(value, item))
    return value
}

type Arrival = {edge: unknown, value: unknown}

function _emissions(kind: string, inputs: {edge: unknown, arrived: unknown, value: unknown, shared: boolean}[], order: number[], rounds: unknown, keys: unknown, count: unknown): Arrival[][] {
    const total = rounds === null ? 1 : _count(rounds)
    const spread = (source: unknown, shared: boolean): unknown[] => {
        const value = _value(source)
        if (rounds === null || shared) return Array.from({length: total}, () => value)
        if (!Array.isArray(value) || value.length !== total) throw new Error("join arrivals do not match their iterations")
        return value
    }
    const rows = inputs.map(item => ({
        edge: _value(item.edge),
        arrived: item.arrived === null ? Array.from({length: total}, () => true) : spread(item.arrived, false).map(value => value === true),
        values: spread(item.value, item.shared || item.value === null),
    }))
    const groupKeys = keys === null ? null : spread(keys, false)
    const needed = count === null ? 0 : _count(count)
    type Group = {key: unknown, queues: Arrival[][], seen: [number, Arrival][], emitted: boolean}
    const groups: Group[] = []
    const emissions: Arrival[][] = []
    const group = (key: unknown): Group => {
        const same = (left: unknown, right: unknown): boolean => {
            if (Array.isArray(left) || Array.isArray(right)) {
                return Array.isArray(left) && Array.isArray(right) && left.length === right.length && left.every((item, index) => same(item, right[index]))
            }
            if (left !== null && right !== null && typeof left === "object" && typeof right === "object") {
                const keys = Object.keys(left as object)
                return keys.length === Object.keys(right as object).length && keys.every(name => name in (right as object) && same((left as any)[name], (right as any)[name]))
            }
            return left === right
        }
        let found = groups.find(candidate => same(candidate.key, key))
        if (found === undefined) {
            found = {key, queues: rows.map(() => []), seen: [], emitted: false}
            groups.push(found)
        }
        return found
    }
    if (groupKeys === null) group(null)
    for (let turn = 0; turn < total; turn++) {
        for (const position of order) {
            const row = rows[position]
            if (!row.arrived[turn]) continue
            const arrival = {edge: row.edge, value: row.values[turn]}
            const found = group(groupKeys === null ? null : groupKeys[turn])
            if (kind === "multimerge") {
                emissions.push([arrival])
            } else if (kind === "discriminator") {
                if (found.emitted) continue
                emissions.push([arrival])
            } else if (kind === "synchronize") {
                found.queues[position].push(arrival)
                if (found.queues.some(queue => queue.length === 0)) continue
                emissions.push(found.queues.map(queue => queue.shift()!))
            } else if (kind === "partial") {
                if (found.emitted) continue
                if (found.seen.every(([seen]) => seen !== position)) found.seen.push([position, arrival])
                if (found.seen.length < needed) continue
                emissions.push([...found.seen].sort((left, right) => left[0] - right[0]).map(([, item]) => item))
            } else {
                found.seen.push([position, arrival])
                continue
            }
            found.emitted = true
        }
    }
    for (const found of groups) {
        if (kind === "synchronize" && (!found.emitted || found.queues.some(queue => queue.length > 0))) {
            throw new Error("synchronize group closed with a missing listed input")
        }
        if (kind === "partial" && !found.emitted) throw new Error("partial join closed without enough distinct inputs")
        if (kind === "reduce") emissions.push(found.seen.map(([, item]) => item))
    }
    return emissions
}

function _firings(rule: string, arrivals: unknown, inputs: number, count: unknown, keyed: boolean, inOrder: boolean): Arrival[][] {
    const needed = count === null ? 0 : _count(count)
    type Group = {key: unknown, queues: Arrival[][], seen: [number, Arrival][], emitted: boolean}
    const groups: Group[] = []
    const firings: Arrival[][] = []
    const same = (left: unknown, right: unknown): boolean => {
        if (Array.isArray(left) || Array.isArray(right)) {
            return Array.isArray(left) && Array.isArray(right) && left.length === right.length && left.every((item, index) => same(item, right[index]))
        }
        if (left !== null && right !== null && typeof left === "object" && typeof right === "object") {
            const keys = Object.keys(left as object)
            return keys.length === Object.keys(right as object).length && keys.every(name => name in (right as object) && same((left as any)[name], (right as any)[name]))
        }
        return left === right
    }
    const group = (key: unknown): Group => {
        let found = groups.find(candidate => same(candidate.key, key))
        if (found === undefined) {
            found = {key, queues: Array.from({length: inputs}, () => []), seen: [], emitted: false}
            groups.push(found)
        }
        return found
    }
    if (!keyed) group(null)
    for (const item of _value(arrivals) as {input: number, edge: unknown, value: unknown, key?: unknown}[]) {
        const position = item.input
        const arrival = {edge: item.edge, value: item.value}
        const found = group(keyed ? item.key : null)
        if (rule === "each") {
            firings.push([arrival])
        } else if (rule === "discriminator") {
            if (found.emitted) continue
            firings.push([arrival])
        } else if (rule === "every") {
            found.queues[position].push(arrival)
            if (found.queues.some(queue => queue.length === 0)) continue
            firings.push(found.queues.map(queue => queue.shift()!))
        } else if (rule === "count") {
            if (found.emitted) continue
            if (found.seen.every(([seen]) => seen !== position)) found.seen.push([position, arrival])
            if (found.seen.length < needed) continue
            firings.push([...found.seen].sort((left, right) => left[0] - right[0]).map(([, kept]) => kept))
        } else {
            found.seen.push([position, arrival])
            continue
        }
        found.emitted = true
    }
    for (const found of groups) {
        if (rule === "every" && (!found.emitted || found.queues.some(queue => queue.length > 0))) {
            throw new Error("synchronize group closed with a missing listed input")
        }
        if (rule === "count" && !found.emitted) throw new Error("partial join closed without enough distinct inputs")
        if (rule === "fold") {
            const seen = inOrder ? found.seen : [...found.seen].sort((left, right) => left[0] - right[0])
            firings.push(seen.map(([, kept]) => kept))
        }
    }
    return firings
}

function _require_arrivals(ready: unknown): number {
    if (ready !== true) throw new Error("synchronize group closed with a missing listed input")
    return 1
}

function _score_span(span: Span, parent: Span, name: string, score: unknown, reason: unknown, evidence: unknown): void {
    const value = _num(score)
    if (value < 0 || value > 1) throw new RangeError("score must be between zero and one")
    if (reason !== null && typeof reason !== "string") throw new TypeError("scorer reason must be a string")
    const input: Record<string, unknown> = {}
    for (const key of ["input", "output", "expected", "metadata"]) {
        if (key in parent.fields) input[key] = _value(parent.fields[key])
    }
    const fields: Record<string, unknown> = {input, output: {score: value}, scores: {[name]: value}}
    if (reason !== null || evidence !== null) fields.metadata = {...(reason !== null ? {reason} : {}), ...(evidence !== null ? {evidence: _value(evidence)} : {})}
    span.log(fields)
    parent.log({scores: {...(parent.fields.scores as Record<string, unknown> ?? {}), [name]: value}})
}

function _agent_result(details: any, output: unknown): any {
    details.output = _serialize(output);
    return details;
}
function _details(root: Span): {output: unknown, spans: Record<string, unknown>[]} {
    const spans: Record<string, unknown>[] = [];
    function visit(scope: Span, parent: number | null, start: number): number {
%traced
        let fields: Record<string, any>;
        try {fields = Object.fromEntries(Object.keys(scope.fields).map(key => [key, _value(_read(scope, key))]));}
        catch(error){scope.fail(error);throw error;}
%plain
        const fields: Record<string, any> = Object.fromEntries(Object.keys(scope.fields).map(key => [key, _value(_read(scope, key))]));
%end
        scope.log(fields);
        if ("metrics" in fields) fields.metrics = scope.fields.metrics;
        for (const key of ["metadata", "metrics"]) {
            if (key in fields && (fields[key] === null || typeof fields[key] !== "object" || Array.isArray(fields[key]))) throw new TypeError(key + " must be an object");
        }
        if ("tags" in fields && (!Array.isArray(fields.tags) || fields.tags.some((tag: unknown) => typeof tag !== "string"))) throw new TypeError("tags must be strings");
        const index = spans.length;
        spans.push({name: scope.name, type: scope.kind, parent, ..._serialize(fields), start});
        const childrenDuration = Object.values(scope.children).reduce((sum, child) => sum + visit(_force(child), index, start + sum), 0);
        const duration = Math.max(fields.duration ?? 0.1, childrenDuration);
        spans[index].duration = duration;
%traced
        scope.close();
        return duration;
    }
    try {
        visit(root, null, 0);
        return {output: _serialize(_read(root, "output")), spans};
    } catch(error) {root.fail(error);throw error;}
    finally {root.closeAll();}
%plain
        return duration;
    }
    visit(root, null, 0);
    return {output: _serialize(_read(root, "output")), spans};
%end
}
"#;

    pub(in crate::mocking::code) const PYTHON: &str = r#"
import math as _math
import json as _json

def _string(value):
    value = _force(value)
    if type(value) is not str: raise TypeError("expected a string")
    return value

def _array(value):
    value = _force(value)
    if type(value) is not list: raise TypeError("expected an array")
    return value

def _num(value):
    value = _force(value)
    if type(value) not in (int, float) or not _math.isfinite(value):
        raise TypeError("expected a finite number")
    if type(value) is int and abs(value) > 9007199254740991:
        raise ValueError("integer exceeds the portable safe range")
    return value

def _check_type(value, kind):
    value = _force(value)
    valid = kind == "any" or (
        (kind == "string" and type(value) is str)
        or (kind == "boolean" and type(value) is bool)
        or (kind == "number" and type(value) in (int, float))
        or (kind == "array" and type(value) is list)
        or (kind == "object" and type(value) is dict)
    )
    if not valid: raise TypeError("upstream field requires " + kind)
    if kind == "number": _num(value)
    return value

def _upper(value): return _string(value).upper()
def _lower(value): return _string(value).lower()
def _trim(value): return _string(value).strip("\u0009\u000a\u000b\u000c\u000d\u0020\u0085\u00a0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000")
def _replace(text, old, new):
    text, old, new = _string(text), _string(old), _string(new)
    return text if old == "" else text.replace(old, new)
def _split(text, separator):
    text, separator = _string(text), _string(separator)
    if not separator: raise ValueError("split separator cannot be empty")
    return text.split(separator)
def _join(array, separator): return _string(separator).join(_text(_force(value)) for value in _array(array))
def _render(template, values):
    return _language_render(_string(template), _force(values), lambda value: _language_text(_force(value)))
def _compose(parts, separator): return _language_compose(_value(parts), _string(separator))
def _sample_items(items, count, random_source):
    return _language_sample(_value(items), _force(count), lambda: _draw(random_source))
def _contains(target, needle):
    target, needle = _force(target), _force(needle)
    if isinstance(target, dict): return _string(needle) in target
    if type(target) is str: return _string(needle) in target
    if needle is not None and type(needle) not in (str, bool, int, float): raise TypeError("contains requires a scalar needle")
    return any(_compatible_equal(_force(value), needle) for value in _array(_value(target)))
def _compatible_equal(a, b):
    if type(a) in (int, float) and type(b) in (int, float): return a == b
    return type(a) is type(b) and type(a) in (str, bool, type(None)) and a == b
def _starts_with(text, prefix): return _string(text).startswith(_string(prefix))
def _ends_with(text, suffix): return _string(text).endswith(_string(suffix))
def _clamp(value, low, high):
    value, low, high = _num(value), _num(low), _num(high)
    if low > high: raise ValueError("clamp bounds are out of order")
    result = min(max(value, low), high)
    return float(result) if any(type(v) is float for v in (value, low, high)) else result
def _round(value):
    value = _num(value)
    magnitude = abs(value)
    base = _math.floor(magnitude)
    rounded = base + (1 if magnitude - base >= 0.5 else 0)
    return _integer(rounded if value >= 0 else -rounded)
def _floor(value): return _integer(_math.floor(_num(value)))
def _ceil(value): return _integer(_math.ceil(_num(value)))
def _abs(value): return abs(_num(value))
def _extreme(values, maximum):
    values = [_num(value) for value in values]
    result = max(values) if maximum else min(values)
    return float(result) if any(type(v) is float for v in values) else result

def _range(low, high, integer, random_source):
    low, high = _num(low), _num(high)
    if integer:
        return _integer(min(high, low + _math.floor(_draw(random_source) * (high - low + 1))))
    return _num(low * (1 - (draw := _draw(random_source))) + high * draw)

def _weighted(weights, readers, random_source):
    total = sum(weights)
    draw = _draw(random_source) * total
    cumulative, last = 0, 0
    for index, weight in enumerate(weights):
        if weight > 0: last = index
        cumulative += weight
        if weight > 0 and draw < cumulative: return readers[index]()
    return readers[last]()

def _normal(random_source):
    return _math.sqrt(-2 * _math.log(1 - _draw(random_source))) * _math.cos(2 * _math.pi * _draw(random_source))

def _gamma(shape, random_source):
    if shape < 1: return _gamma(shape + 1, random_source) * (1 - _draw(random_source)) ** (1 / shape)
    d = shape - 1 / 3
    c = 1 / _math.sqrt(9 * d)
    for _ in range(10000):
        x = _normal(random_source)
        v = 1 + c * x
        if v <= 0: continue
        v = v ** 3
        u = 1 - _draw(random_source)
        if u < 1 - 0.0331 * x ** 4 or _math.log(u) < x*x/2 + d*(1-v+_math.log(v)): return d*v
    raise ValueError("random source did not converge")

def _sample(kind, args, random_source):
    if kind == "normal": value = args[0] + args[1] * _normal(random_source)
    elif kind == "lognormal": value = args[0] * _math.exp(args[1] * _normal(random_source))
    elif kind == "exponential": value = -args[0] * _math.log(1 - _draw(random_source))
    elif kind == "pareto": value = args[0] / (1 - _draw(random_source)) ** (1 / args[1])
    elif kind == "beta":
        a, b = _gamma(args[0], random_source), _gamma(args[1], random_source)
        value = a / (a + b)
    elif kind == "poisson":
        mean = args[0]
        if mean < 30:
            draw, mass, value = _draw(random_source), _math.exp(-mean), 0
            cumulative = mass
            while draw > cumulative:
                value += 1
                mass *= mean / value
                cumulative += mass
                if value > 10000: raise ValueError("Poisson sample did not converge")
        else:
            # Transformed rejection sampling (PTRS), with a bounded retry loop.
            b = 0.931 + 2.53 * _math.sqrt(mean)
            a = -0.059 + 0.02483 * b
            inverse_alpha = 1.1239 + 1.1328 / (b - 3.4)
            threshold = 0.9277 - 3.6224 / (b - 2)
            for _ in range(10000):
                u, v = _draw(random_source) - 0.5, 1 - _draw(random_source)
                us = 0.5 - abs(u)
                if us == 0: continue
                candidate = _math.floor((2*a/us + b)*u + mean + 0.43)
                if us >= 0.07 and v <= threshold and candidate >= 0:
                    value = candidate
                    break
                if candidate < 0 or (us < 0.013 and v > us): continue
                if _math.log(v * inverse_alpha / (a/(us*us) + b)) <= -mean + candidate*_math.log(mean) - _math.lgamma(candidate + 1):
                    value = candidate
                    break
            else: raise ValueError("Poisson sample did not converge")
        value = _integer(value)
    else: raise ValueError("unknown distribution")
    return _num(value)

def _random_text(alphabet, length, random_source):
    return "".join(alphabet[_pick(len(alphabet), random_source)] for _ in range(_count(length)))
{samplers}
def _uuid(random_source):
    data = [_pick(256, random_source) for _ in range(16)]
    data[6], data[8] = (data[6] & 15) | 64, (data[8] & 63) | 128
    text = "".join(f"{byte:02x}" for byte in data)
    return f"{text[:8]}-{text[8:12]}-{text[12:16]}-{text[16:20]}-{text[20:]}"
"#;

    pub(in crate::mocking::code) const TYPESCRIPT: &str = r#"
class _Float {
    value: number;
    constructor(value: number) { this.value = value; }
}
// a float keeps its kind in a wrapper, which reads as a number wherever a number is expected
function _float(value: number): number {
    if (!Number.isFinite(value)) throw new RangeError("non-finite result");
    return new _Float(value) as unknown as number;
}
function _is_float(value: unknown): boolean {
    return value instanceof _Float || (typeof value === "number" && !Number.isInteger(value));
}

function _string(value: unknown): string {
    value = _force(value);
    if (typeof value !== "string") throw new TypeError("expected a string");
    return value;
}
function _array(value: unknown): unknown[] {
    value = _force(value);
    if (!Array.isArray(value)) throw new TypeError("expected an array");
    return value;
}
function _num(value: unknown): number {
    value = _force(value);
    if (value instanceof _Float) return value.value;
    if (typeof value !== "number" || !Number.isFinite(value)) throw new TypeError("expected a finite number");
    if (Number.isInteger(value) && !Number.isSafeInteger(value)) throw new RangeError("integer exceeds the portable safe range");
    return value;
}
function _check_type(value: unknown, kind: string): unknown {
    value = _force(value);
    const valid = kind === "any"
        || (kind === "string" && typeof value === "string")
        || (kind === "boolean" && typeof value === "boolean")
        || (kind === "number" && (typeof value === "number" || value instanceof _Float))
        || (kind === "array" && Array.isArray(value))
        || (kind === "object" && value !== null && typeof value === "object" && !Array.isArray(value) && !(value instanceof _Float));
    if (!valid) throw new TypeError("upstream field requires " + kind);
    if (kind === "number") _num(value);
    return value;
}
function _upper(value: unknown): string { return _string(value).toUpperCase(); }
function _lower(value: unknown): string { return _string(value).toLowerCase(); }
function _trim(value: unknown): string { return _string(value).replace(/^[\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+|[\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+$/gu, ""); }
function _replace(text: unknown, old: unknown, replacement: unknown): string {
    const value = _string(text), from = _string(old), to = _string(replacement);
    return from === "" ? value : value.split(from).join(to);
}
function _split(text: unknown, separator: unknown): string[] {
    const value = _string(text), delimiter = _string(separator);
    if (delimiter === "") throw new RangeError("split separator cannot be empty");
    return value.split(delimiter);
}
function _join(array: unknown, separator: unknown): string { return _array(array).map(value => _text(_force(value))).join(_string(separator)); }
function _render(template: unknown, values: unknown): string { return _language_render(_string(template), _force(values), value => { value = _force(value); return _language_text(value instanceof _Float ? _language_float(value.value) : value); }); }
function _compose(parts: unknown, separator: unknown): string { return _language_compose(_value(parts), _string(separator)); }
function _sample_items(items: unknown, count: unknown, randomSource: () => number): unknown[] { const value = _force(count); return _language_sample(_value(items), value instanceof _Float ? NaN : value, () => _draw(randomSource)); }
function _contains(target: unknown, needle: unknown): boolean {
    target = _force(target); needle = _force(needle);
    if (target !== null && typeof target === "object" && !Array.isArray(target) && !(target instanceof _Float)) {
        return Object.hasOwn(target, _string(needle));
    }
    if (needle instanceof _Float) needle = needle.value;
    if (typeof target === "string") return target.includes(_string(needle));
    if (needle !== null && !["string", "boolean", "number"].includes(typeof needle)) throw new TypeError("contains requires a scalar needle");
    return _array(_value(target)).some(value => { value = _force(value); return (value instanceof _Float ? value.value : value) === needle; });
}
function _starts_with(text: unknown, prefix: unknown): boolean { return _string(text).startsWith(_string(prefix)); }
function _ends_with(text: unknown, suffix: unknown): boolean { return _string(text).endsWith(_string(suffix)); }
function _clamp(value: unknown, low: unknown, high: unknown): number {
    const number = _num(value), min = _num(low), max = _num(high);
    if (min > max) throw new RangeError("clamp bounds are out of order");
    const result = Math.min(Math.max(number, min), max);
    return [value, low, high].some(_is_float) ? _float(result) : result;
}
function _round(value: unknown): number { const number = _num(value), magnitude = Math.abs(number), base = Math.floor(magnitude); const rounded = base + (magnitude - base >= 0.5 ? 1 : 0); return _integer(number >= 0 ? rounded : -rounded); }
function _floor(value: unknown): number { return _integer(Math.floor(_num(value))); }
function _ceil(value: unknown): number { return _integer(Math.ceil(_num(value))); }
function _abs(value: unknown): number { const result = Math.abs(_num(value)); return _is_float(value) ? _float(result) : result; }
function _extreme(values: unknown[], maximum: number): number {
    const numbers = values.map(_num);
    const result = numbers.reduce((a, b) => maximum ? Math.max(a, b) : Math.min(a, b));
    return values.some(_is_float) ? _float(result) : result;
}
function _range(low: number, high: number, integer: number, randomSource: () => number): number {
    _num(low); _num(high);
    const draw = _draw(randomSource);
    return integer ? _integer(Math.min(high, low + Math.floor(draw * (high - low + 1)))) : _float(low * (1 - draw) + high * draw);
}
function _weighted(weights: number[], readers: Array<() => unknown>, randomSource: () => number): unknown {
    const total = weights.reduce((a, b) => a + b, 0), draw = _draw(randomSource) * total;
    let cumulative = 0, last = 0;
    for (let index = 0; index < weights.length; index++) {
        if (weights[index] > 0) last = index;
        cumulative += weights[index];
        if (weights[index] > 0 && draw < cumulative) return readers[index]();
    }
    return readers[last]();
}
function _normal(randomSource: () => number): number {
    return Math.sqrt(-2 * Math.log(1 - _draw(randomSource))) * Math.cos(2 * Math.PI * _draw(randomSource));
}
function _gamma(shape: number, randomSource: () => number): number {
    if (shape < 1) return _gamma(shape + 1, randomSource) * Math.pow(1 - _draw(randomSource), 1 / shape);
    const d = shape - 1 / 3, c = 1 / Math.sqrt(9 * d);
    for (let attempt = 0; attempt < 10000; attempt++) {
        const x = _normal(randomSource);
        let v = 1 + c * x;
        if (v <= 0) continue;
        v = v ** 3;
        const u = 1 - _draw(randomSource);
        if (u < 1 - 0.0331 * x ** 4 || Math.log(u) < x*x/2 + d*(1-v+Math.log(v))) return d*v;
    }
    throw new RangeError("random source did not converge");
}
function _log_factorial(value: number): number {
    if (value < 256) {
        let result = 0;
        for (let i = 2; i <= value; i++) result += Math.log(i);
        return result;
    }
    const x = value + 1;
    return (x-0.5)*Math.log(x)-x+0.9189385332046727 + 1/(12*x) - 1/(360*x*x*x);
}
function _sample(kind: string, args: number[], randomSource: () => number): number {
    let value: number;
    if (kind === "normal") value = args[0] + args[1] * _normal(randomSource);
    else if (kind === "lognormal") value = args[0] * Math.exp(args[1] * _normal(randomSource));
    else if (kind === "exponential") value = -args[0] * Math.log(1 - _draw(randomSource));
    else if (kind === "pareto") value = args[0] / Math.pow(1 - _draw(randomSource), 1 / args[1]);
    else if (kind === "beta") { const a = _gamma(args[0], randomSource), b = _gamma(args[1], randomSource); value = a / (a + b); }
    else if (kind === "poisson") {
        const mean = args[0];
        if (mean < 30) {
            const draw = _draw(randomSource);
            let mass = Math.exp(-mean), cumulative = mass;
            value = 0;
            while (draw > cumulative) {
                value++; mass *= mean / value; cumulative += mass;
                if (value > 10000) throw new RangeError("Poisson sample did not converge");
            }
        } else {
            const b = 0.931 + 2.53*Math.sqrt(mean), a = -0.059 + 0.02483*b;
            const inverseAlpha = 1.1239 + 1.1328/(b-3.4), threshold = 0.9277 - 3.6224/(b-2);
            value = NaN;
            for (let attempt = 0; attempt < 10000; attempt++) {
                const u = _draw(randomSource)-0.5, v = 1-_draw(randomSource), us = 0.5-Math.abs(u);
                if (us === 0) continue;
                const candidate = Math.floor((2*a/us+b)*u + mean + 0.43);
                if (us >= 0.07 && v <= threshold && candidate >= 0) { value = candidate; break; }
                if (candidate < 0 || (us < 0.013 && v > us)) continue;
                if (Math.log(v*inverseAlpha/(a/(us*us)+b)) <= -mean + candidate*Math.log(mean) - _log_factorial(candidate)) {
                    value = candidate; break;
                }
            }
            if (!Number.isFinite(value)) throw new RangeError("Poisson sample did not converge");
        }
    } else throw new Error("unknown distribution");
    return kind === "poisson" ? _integer(value) : _float(value);
}
function _random_text(alphabet: string, length: number, randomSource: () => number): string {
    return Array.from({length: _count(length)}, () => alphabet[_pick(alphabet.length, randomSource)]).join("");
}
{samplers}
function _uuid(randomSource: () => number): string {
    const data = Array.from({length: 16}, () => _pick(256, randomSource));
    data[6] = (data[6] & 15) | 64; data[8] = (data[8] & 63) | 128;
    const text = data.map(byte => byte.toString(16).padStart(2, "0")).join("");
    return text.slice(0,8)+"-"+text.slice(8,12)+"-"+text.slice(12,16)+"-"+text.slice(16,20)+"-"+text.slice(20);
}
"#;
}

pub(in crate::mocking::code) const PY_LANGUAGE: &str = r#"
def _language_repeat(limit, body, guard):
    history = []
    for _ in range(limit + 1):
        value = body(history, None)
        again = guard(history, value)
        if type(again) is not bool: raise TypeError("loop guard must be boolean")
        history.append({"gives": value})
        if not again: return [entry["gives"] for entry in history]
    raise ValueError("loop exceeded max_traversals")

def _language_fold(items, initial, combine):
    for item in items:
        initial = combine(initial, item)
    return [*items, initial]

def _language_collect(items, body, violation):
    if not isinstance(items, list): raise TypeError("each needs a list")
    if items and violation: raise ValueError(violation)
    return [value for index, item in enumerate(items) for value in body(item, index, len(items))]


def _language_sequence(start, end):
    if type(start) is not int or type(end) is not int: raise TypeError("an interval endpoint must be an integer")
    return list(range(start, end + 1))

def _language_float(value): return float(value)

def _language_float_text(value):
    if value != value or value in (float("inf"), float("-inf")): raise ValueError("non-finite render number")
    if value == 0: return "-0.0" if str(value).startswith("-") else "0.0"
    sign = "-" if value < 0 else ""
    mantissa, _, power = str(abs(value)).lower().partition("e")
    whole, _, fraction = mantissa.partition(".")
    digits = whole + fraction
    point = len(whole) + int(power or "0")
    leading = len(digits) - len(digits.lstrip("0"))
    digits = digits.lstrip("0").rstrip("0")
    point -= leading
    exponent = point - 1
    if exponent < -5 or exponent >= 16:
        coefficient = digits[0] + ("." + digits[1:] if len(digits) > 1 else "")
        return sign + coefficient + "e" + ("+" if exponent >= 0 else "") + str(exponent)
    if point <= 0: return sign + "0." + "0" * -point + digits
    if point >= len(digits): return sign + digits + "0" * (point - len(digits)) + ".0"
    return sign + digits[:point] + "." + digits[point:]

def _language_math(op, values):
    if any(type(value) not in (int, float) for value in values): raise TypeError("expected numbers")
    floating = any(type(value) is float for value in values)
    a = values[0]
    if op == "neg": result = -a
    elif op == "abs": result = abs(a)
    elif op == "min": result = min(values)
    elif op == "max": result = max(values)
    elif op == "clamp":
        if values[1] > values[2]: raise ValueError("clamp bounds out of order")
        result = max(values[1], min(values[2], a))
    else:
        b = values[1]
        if op == "+": result = a + b
        elif op == "-": result = a - b
        elif op == "*": result = a * b
        elif op == "/": result = a / b if floating else (abs(a) // abs(b)) * (-1 if (a < 0) != (b < 0) else 1)
        else:
            import math
            result = math.fmod(a, b) if floating else a - ((abs(a) // abs(b)) * (-1 if (a < 0) != (b < 0) else 1)) * b
    return float(result) if floating else result

def _language_text(value):
    if type(value) is str: return value
    if type(value) is bool: return "true" if value else "false"
    if type(value) is float: return _language_float_text(value)
    if type(value) is int: return str(value)
    raise TypeError("render values must be strings, numbers, or booleans")

def _language_render(template, values, text=_language_text):
    if type(template) is not str or type(values) is not dict:
        raise TypeError("render expects a string and an object")
    result, i = [], 0
    while i < len(template):
        ch = template[i]
        if ch in "{}":
            if i + 1 < len(template) and template[i + 1] == ch:
                result.append(ch)
                i += 2
                continue
            if ch == "}": raise ValueError("unmatched render brace")
            end = template.find("}", i + 1)
            if end < 0: raise ValueError("unmatched render brace")
            key = template[i + 1:end]
            if not key or "{" in key or key not in values:
                raise ValueError("invalid or missing render name: " + key)
            result.append(text(values[key]))
            i = end + 1
        else:
            result.append(ch)
            i += 1
    return "".join(result)

def _language_compose(parts, separator):
    if type(parts) is not list or type(separator) is not str:
        raise TypeError("compose expects an array and a string")
    result = []
    for part in parts:
        if part is None: continue
        if type(part) is not str: raise TypeError("compose parts must be strings or null")
        if part != "": result.append(part)
    return separator.join(result)

def _language_sample(items, count, random_source):
    if type(items) is not list or type(count) is not int or not 0 <= count <= len(items):
        raise ValueError("sample count must be an integer between zero and the array length")
    result, available = [], len(items)
    for item in items:
        if count > 0 and (count == available or int(random_source() * available) < count):
            result.append(item)
            count -= 1
        available -= 1
    return result
"#;

pub(in crate::mocking::code) const TS_LANGUAGE: &str = r#"
class _LanguageFloat {
    readonly value: number;
    constructor(value: number) { this.value = value; }
    valueOf(): number { return this.value; }
}
function _language_repeat(limit: any, body: (history: any[], current: any) => any, guard: (history: any[], current: any) => any): any[] {
    const history: any[] = []
    for (let i = 0; i <= limit; i++) {
        const value = body(history, null)
        const again = guard(history, value)
        if (typeof again !== "boolean") throw new TypeError("loop guard must be boolean")
        history.push({gives: value})
        if (!again) return history.map(entry => entry.gives)
    }
    throw new Error("loop exceeded max_traversals")
}

function _language_fold(items: unknown, initial: any, combine: (acc: any, item: any) => any): any {
    if (!Array.isArray(items)) throw new TypeError("reduce needs a list")
    return [...items, items.reduce(combine, initial)]
}

function _language_collect(items: unknown, body: (item: any, index: number, count: number) => any[], violation: string): any[] {
    if (!Array.isArray(items)) throw new TypeError("each needs a list")
    if (items.length && violation) throw new Error(violation)
    return items.flatMap((item, index) => body(item, index, items.length))
}

function _language_sequence(start: any, end: any): number[] {
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end)) throw new TypeError("an interval endpoint must be an integer");
    return Array.from({length: end - start + 1}, (_, index) => start + index);
}
function _language_float(value: number): any { return new _LanguageFloat(value); }
function _language_float_text(value: number): string {
    if (!Number.isFinite(value)) throw new Error("non-finite render number");
    if (value === 0) return Object.is(value, -0) ? "-0.0" : "0.0";
    const sign = value < 0 ? "-" : "", [mantissa, power = "0"] = String(Math.abs(value)).toLowerCase().split("e");
    const [whole, fraction = ""] = mantissa.split(".");
    let digits = whole + fraction, point = whole.length + Number(power);
    point -= digits.length - digits.replace(/^0+/, "").length;
    digits = digits.replace(/^0+/, "").replace(/0+$/, "");
    const exponent = point - 1;
    if (exponent < -5 || exponent >= 16) return sign + digits[0] + (digits.length > 1 ? "." + digits.slice(1) : "") + "e" + (exponent >= 0 ? "+" : "") + exponent;
    if (point <= 0) return sign + "0." + "0".repeat(-point) + digits;
    if (point >= digits.length) return sign + digits + "0".repeat(point - digits.length) + ".0";
    return sign + digits.slice(0, point) + "." + digits.slice(point);
}
function _language_math(op: string, values: any[]): any {
    if (values.some(value => !(value instanceof _LanguageFloat) && typeof value !== "number")) throw new TypeError("expected numbers");
    const floating = values.some(value => value instanceof _LanguageFloat || !Number.isInteger(value));
    const numbers = values.map(Number), [a, b] = numbers;
    let result: number;
    if (op === "neg") result = -a;
    else if (op === "abs") result = Math.abs(a);
    else if (op === "min") result = Math.min(...numbers);
    else if (op === "max") result = Math.max(...numbers);
    else if (op === "clamp") {
        if (b > numbers[2]) throw new Error("clamp bounds out of order");
        result = Math.max(b, Math.min(numbers[2], a));
    } else if (op === "+") result = a + b;
    else if (op === "-") result = a - b;
    else if (op === "*") result = a * b;
    else {
        if (b === 0) throw new Error("division by zero");
        result = op === "/" ? (floating ? a / b : Math.trunc(a / b)) : a % b;
    }
    if (!Number.isFinite(result)) throw new Error("non-finite number");
    return floating ? _language_float(result) : (result === 0 ? 0 : result);
}
function _language_text(value: unknown): string {
    if (value instanceof _LanguageFloat) return _language_float_text(value.value);
    if (typeof value === "number") return Number.isInteger(value) && !Object.is(value, -0) ? String(value) : _language_float_text(value);
    if (typeof value === "string" || typeof value === "boolean") return String(value);
    throw new TypeError("render values must be strings, numbers, or booleans");
}
function _language_render(template: unknown, values: unknown, text: (value: unknown) => string = _language_text): string {
    if (typeof template !== "string" || values === null || typeof values !== "object" || Array.isArray(values)) throw new TypeError("render expects a string and an object");
    let result = "";
    for (let i = 0; i < template.length;) {
        const ch = template[i];
        if (ch === "{" || ch === "}") {
            if (template[i + 1] === ch) { result += ch; i += 2; continue; }
            if (ch === "}") throw new Error("unmatched render brace");
            const end = template.indexOf("}", i + 1);
            if (end < 0) throw new Error("unmatched render brace");
            const key = template.slice(i + 1, end);
            if (!key || key.includes("{") || !Object.prototype.hasOwnProperty.call(values, key)) throw new Error("invalid or missing render name: " + key);
            result += text((values as Record<string, unknown>)[key]);
            i = end + 1;
        } else { result += ch; i++; }
    }
    return result;
}
function _language_compose(parts: unknown, separator: unknown): string {
    if (!Array.isArray(parts) || typeof separator !== "string") throw new TypeError("compose expects an array and a string");
    return parts.filter(part => {
        if (part === null) return false;
        if (typeof part !== "string") throw new TypeError("compose parts must be strings or null");
        return part !== "";
    }).join(separator);
}
function _language_sample(items: unknown, count: unknown, randomSource: () => number): unknown[] {
    if (!Array.isArray(items) || typeof count !== "number" || !Number.isSafeInteger(count) || count < 0 || count > items.length) throw new Error("sample count must be an integer between zero and the array length");
    const result: unknown[] = [];
    let remaining = count, available = items.length;
    for (const item of items) {
        if (remaining > 0 && (remaining === available || Math.floor(randomSource() * available) < remaining)) { result.push(item); remaining--; }
        available--;
    }
    return result;
}
"#;

use runtime::*;

// The order the fields of each object are written in, wherever the agent writes one out.
pub(in crate::mocking::code) fn written_orders(agent: &crate::mocking::code::lowering::Agent) -> Vec<Vec<String>> {
    use crate::mocking::code::lowering::code;
    let mut orders: Vec<Vec<String>> = Vec::new();
    let mut note = |value: &mut code::Expr| {
        if let code::Expr::Object(fields) = value {
            let keys: Vec<String> = fields.iter().map(|(key, _)| key.clone()).collect();
            if keys.len() > 1 && !orders.contains(&keys) {
                orders.push(keys);
            }
        }
    };
    for function in &agent.functions {
        code::rewrite(&mut function.body.clone(), &mut note);
    }
    for (_, value) in &agent.constants {
        code::rewrite_expr(&mut value.clone(), &mut note);
    }
    orders
}

// The fields of a type in the order the agent writes them: as an object with just these fields is
// written, and failing that by where each field first stands in any object.
fn written_order<'k>(keys: impl Iterator<Item = &'k String>, orders: &[Vec<String>]) -> Vec<&'k String> {
    let mut keys: Vec<&String> = keys.collect();
    let whole = (orders.iter()).find(|order| order.len() == keys.len() && keys.iter().all(|key| order.contains(key)));
    let place = |key: &String| match whole {
        Some(order) => order.iter().position(|written| written == key),
        None => orders
            .iter()
            .filter_map(|order| order.iter().position(|written| written == key))
            .min(),
    };
    keys.sort_by_key(|key| place(key).unwrap_or(usize::MAX));
    keys
}

fn contract_type(
    schema: &serde_json::Value,
    lang: ScorerLang,
    name: &str,
    orders: &[Vec<String>],
    declarations: &mut Vec<String>,
    known: &mut Vec<(serde_json::Value, String)>,
) -> String {
    if let Some((_, name)) = known.iter().find(|(existing, _)| existing == schema) {
        return name.clone();
    }
    // a message is the same thing wherever it is held, so it is named for what it is
    let message = (schema["properties"].as_object()).is_some_and(|fields| {
        fields.len() == 2
            && ["role", "content"]
                .iter()
                .all(|key| fields.get(*key) == Some(&serde_json::json!({"type":"string"})))
    });
    let base = if message {
        "ChatMessage".to_string()
    } else {
        name.to_string()
    };
    let mut name = base.clone();
    let mut suffix = 2;
    while known.iter().any(|(_, existing)| existing == &name) {
        name = format!("{base}{suffix}");
        suffix += 1;
    }
    let name = name.as_str();
    let python = lang == ScorerLang::Python;
    if let Some(items) = schema.get("anyOf").and_then(serde_json::Value::as_array) {
        return format!(
            "{} | {}",
            contract_type(&items[0], lang, name, orders, declarations, known),
            if python { "None" } else { "null" }
        );
    }
    match schema["type"].as_str() {
        Some("string") => if python { "str" } else { "string" }.into(),
        Some("integer") => if python { "int" } else { "number" }.into(),
        Some("number") => if python { "int | float" } else { "number" }.into(),
        Some("boolean") => if python { "bool" } else { "boolean" }.into(),
        Some("null") => if python { "None" } else { "null" }.into(),
        Some("array") => {
            let item = contract_type(&schema["items"], lang, &format!("{name}Item"), orders, declarations, known);
            if python {
                format!("list[{item}]")
            } else {
                format!("Array<{item}>")
            }
        }
        Some("object") => {
            let fields = schema["properties"].as_object().unwrap();
            let keys = written_order(fields.keys(), orders);
            let members: Vec<_> = keys
                .iter()
                .map(|key| {
                    let field_type = contract_type(
                        &fields[*key],
                        lang,
                        &key.split('_')
                            .map(|part| {
                                let mut chars = part.chars();
                                chars
                                    .next()
                                    .map(|c| c.to_uppercase().to_string() + chars.as_str())
                                    .unwrap_or_default()
                            })
                            .collect::<String>(),
                        orders,
                        declarations,
                        known,
                    );
                    format!("{}: {field_type}", serde_json::to_string(key).unwrap())
                })
                .collect();
            if python
                && fields.keys().all(|key| {
                    identifier(key)
                        && ![
                            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
                            "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in",
                            "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
                            "yield",
                        ]
                        .contains(&key.as_str())
                })
            {
                let body = if members.is_empty() {
                    "    pass".into()
                } else {
                    members
                        .iter()
                        .zip(&keys)
                        .map(|(member, key)| format!("    {key}: {}", member.split_once(": ").unwrap().1))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                declarations.push(format!("class {name}(TypedDict):\n{body}\n"));
            } else if python {
                declarations.push(format!("{name} = TypedDict({name:?}, {{{}}})", members.join(", ")));
            } else {
                declarations.push(format!("type {name} = {{{}}};", members.join("; ")));
            }
            known.push((schema.clone(), name.to_string()));
            name.into()
        }
        _ => if python { "Any" } else { "unknown" }.into(),
    }
}

// The helpers an agent calls by name read as ordinary library functions, and a provider's helpers
// read by the names the provider gives them.
fn library_names(lang: ScorerLang, helpers: &[Helper]) -> Vec<(&'static str, &'static str)> {
    let names = if lang == ScorerLang::Python {
        [
            ("_index", "item_at"),
            ("_trim", "trim_text"),
            ("_compose", "compose_text"),
            ("_text", "format_value"),
            ("_duration", "duration_seconds"),
            ("checked_number", "checked_number"),
            ("validate_input", "validate_input"),
            ("_array", "as_list"),
            ("_uuid", "new_uuid"),
            ("_range", "sample_range"),
            ("_sequence", "integer_interval"),
            ("_collect_items", "collect_items"),
            ("_fold", "fold_items"),
            ("_agent_result", "agent_result"),
            ("_slice", "slice_items"),
            ("_len", "length_of"),
            ("_count", "as_count"),
            ("_equal", "values_equal"),
            ("_arithmetic", "calculate"),
            ("_require_arrivals", "require_arrivals"),
            ("_emissions", "group_arrivals"),
            ("_firings", "join_firings"),
            ("_select", "select_option"),
            ("_weighted", "weighted_option"),
            ("_num", "as_number"),
            ("_boolean", "as_boolean"),
            ("_integer", "as_integer"),
            ("_floor", "round_down"),
            ("_ceil", "round_up"),
            ("_round", "round_number"),
            ("_abs", "absolute"),
            ("_clamp", "clamp"),
            ("_standing", "standing"),
            ("_snapshot", "copy_of"),
        ]
    } else {
        [
            ("_index", "itemAt"),
            ("_trim", "trimText"),
            ("_compose", "composeText"),
            ("_text", "formatValue"),
            ("_duration", "durationSeconds"),
            ("checked_number", "checkedNumber"),
            ("validate_input", "validateInput"),
            ("_array", "asList"),
            ("_uuid", "newUuid"),
            ("_range", "sampleRange"),
            ("_sequence", "integerInterval"),
            ("_collect_items", "collectItems"),
            ("_fold", "foldItems"),
            ("_agent_result", "agentResult"),
            ("_slice", "sliceItems"),
            ("_len", "lengthOf"),
            ("_count", "asCount"),
            ("_equal", "valuesEqual"),
            ("_arithmetic", "calculate"),
            ("_require_arrivals", "requireArrivals"),
            ("_emissions", "groupArrivals"),
            ("_firings", "joinFirings"),
            ("_select", "selectOption"),
            ("_weighted", "weightedOption"),
            ("_num", "asNumber"),
            ("_boolean", "asBoolean"),
            ("_integer", "asInteger"),
            ("_floor", "roundDown"),
            ("_ceil", "roundUp"),
            ("_round", "roundNumber"),
            ("_abs", "absolute"),
            ("_clamp", "clamp"),
            ("_standing", "standing"),
            ("_snapshot", "copyOf"),
        ]
    };
    let mut names = names.to_vec();
    names.extend(helpers.iter().filter_map(|helper| Some((helper.name, helper.reads_as?))));
    names.extend(
        helpers
            .iter()
            .filter_map(|helper| helper.whole.map(|whole| (whole.name, whole.reads_as))),
    );
    names
}

// The name an operation's helper reads by in generated code.
fn op_name(op: crate::mocking::code::lowering::code::Op, lang: ScorerLang) -> &'static str {
    (library_names(lang, &[]).into_iter())
        .find(|(name, _)| *name == op.name())
        .map_or(op.name(), |(_, reads_as)| reads_as)
}

// A text with every helper in it called by the name it reads as.
fn renamed(source: &str, names: &[(&str, &str)]) -> String {
    let mut output = String::new();
    let mut word = String::new();
    for c in source.chars().chain(std::iter::once('\n')) {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            output.push_str(
                names
                    .iter()
                    .find(|(old, _)| old == &word)
                    .map(|(_, new)| *new)
                    .unwrap_or(&word),
            );
            word.clear();
            output.push(c);
        }
    }
    output
}

/// The runtime module the agents of a project share.
///
/// It is whole whichever agents are built, so that building one agent leaves the module
/// the others import as it was. `helpers` are those of every function the providers have.
pub(in crate::mocking::code) fn runtime(lang: ScorerLang, tracing: Option<&str>, helpers: &[Helper]) -> String {
    // a template keeps the lines from `%traced` only for a target that traces, and those from `%plain` only for one that does not
    let kept = |template: &str| -> String {
        let mut keep = true;
        let mut text = String::new();
        for line in template.lines() {
            match line {
                "%traced" => keep = tracing.is_some(),
                "%plain" => keep = tracing.is_none(),
                "%end" => keep = true,
                _ if keep => {
                    text.push_str(line);
                    text.push('\n');
                }
                _ => {}
            }
        }
        text.replace("%alphabet", super::super::lowering::ALPHANUMERIC)
    };
    let tracing = tracing.unwrap_or_default();
    let base = match lang {
        ScorerLang::Python => format!("{PYTHON_HELPERS}\n{}\n{tracing}", kept(PY_RUNTIME)),
        ScorerLang::Typescript => format!("{TYPESCRIPT_HELPERS}\n{}\n{tracing}", kept(TS_RUNTIME)),
    };
    let names = library_names(lang, helpers);
    // a helper that stands in a module of its own is not part of the runtime every agent shares
    let shared: Vec<Helper> = (helpers.iter()).filter(|helper| helper.module.is_none()).copied().collect();
    format!(
        "{}\n{}",
        renamed(&base, &names),
        renamed(&runtime_helpers(lang, &shared), &names)
    )
}

/// The text of the helpers that stand in one module of their own, called as the runtime calls them.
pub(in crate::mocking::code) fn module(lang: ScorerLang, name: &str, helpers: &[Helper]) -> String {
    let group: Vec<_> = helpers.iter().filter(|helper| helper.module == Some(name)).copied().collect();
    let mut text: String = group.iter().map(|helper| helper.text).collect();
    text.push_str(&provider_runtimes(lang, &group));
    renamed(&text, &library_names(lang, helpers))
}

/// The functions of one agent, the types it declares, and those of them its functions name.
///
/// The module that holds the functions imports what they read, which the assembly writes.
pub(in crate::mocking::code) fn agent(
    agent: &crate::mocking::code::lowering::Agent,
    lang: ScorerLang,
    orders: &[Vec<String>],
) -> (String, Option<String>, Vec<String>) {
    let (functions, types, named) = written(agent, lang, orders);
    let source = match lang {
        ScorerLang::Python => format!("{functions}\nif __name__ == \"__main__\":\n    print(run())\n"),
        ScorerLang::Typescript => format!("{functions}\nif (import.meta.main) console.log(run());\n"),
    };
    (source, types, named)
}

/// The module that stands in for a system outside an agent, and the agent's types it names.
pub(in crate::mocking::code) fn outside(
    system: &crate::mocking::code::lowering::Outside,
    agent: &crate::mocking::code::lowering::Agent,
    lang: ScorerLang,
    defined: &[String],
    fields: &mut String,
) -> (String, Vec<String>) {
    use crate::mocking::code::lowering::code;
    let mut module = crate::mocking::code::lowering::Agent {
        functions: system.functions.clone(),
        constants: Vec::new(),
        helpers: agent.helpers.clone(),
        contracts: agent.contracts.clone(),
        systems: Vec::new(),
    };
    let reserved = crate::mocking::code::lowering::reserved();
    let member_name = |name: &str| {
        if !name.chars().any(|c| c.is_ascii_uppercase()) || name.chars().any(|c| c.is_ascii_lowercase()) {
            return name.to_owned();
        }
        let candidate = crate::mocking::code::lowering::cased(&name.to_ascii_lowercase(), lang);
        if reserved.contains(&candidate) || defined.contains(&candidate) || !identifier(&candidate) {
            name.to_owned()
        } else {
            candidate
        }
    };
    for (name, value) in &system.constants {
        let timing = name == "TIMING" && matches!(value, Expr::Array(_)) && defined.iter().any(|n| n == "CLOCK");
        let value = expression(value, lang);
        let open = system.open.contains(name);
        let name = member_name(name);
        match lang {
            ScorerLang::Python => fields.push_str(&format!("        self.{name} = {value}\n")),
            ScorerLang::Typescript => {
                // one array type across graphs with different states
                let kind = if timing {
                    ": Parameters<typeof standing>[0]"
                } else if open {
                    ": Record<string, any>"
                } else {
                    ""
                };
                fields.push_str(&format!("    {name}{kind} = {value};\n"));
            }
        }
    }
    for method in &mut module.functions {
        method.exported = false;
        if lang == ScorerLang::Python {
            method.parameters.insert(
                0,
                code::Parameter {
                    name: "self".into(),
                    ..Default::default()
                },
            );
        }
        code::rewrite(&mut method.body, &mut |value| {
            if let Expr::Name(name) = value
                && defined.contains(name)
            {
                let owner = if lang == ScorerLang::Python { "self" } else { "this" };
                *value = Expr::from(owner).member(member_name(name));
            }
        });
    }
    let (functions, _, named) = written(&module, lang, &written_orders(&module));
    let methods = functions
        .lines()
        .map(|line| {
            if line.is_empty() {
                return "\n".to_owned();
            }
            let line = line.strip_prefix("function ").unwrap_or(line);
            format!("    {line}\n")
        })
        .collect();
    (methods, named)
}

pub(in crate::mocking::code) fn system_class(lang: ScorerLang, fields: &str, methods: &str, names: &[String]) -> String {
    match lang {
        ScorerLang::Python => {
            let init = if fields.is_empty() {
                String::new()
            } else {
                format!("    def __init__(self):\n{fields}\n")
            };
            let aliases: String = names.iter().map(|name| format!("{name} = _instance.{name}\n")).collect();
            format!("class System:\n{init}{methods}\n\n_instance = System()\n{aliases}")
        }
        ScorerLang::Typescript => {
            let aliases: String = names
                .iter()
                .map(|name| format!("const {name} = _instance.{name}.bind(_instance);\n"))
                .collect();
            format!("class System {{\n{fields}\n{methods}}}\n\nconst _instance = new System();\n{aliases}")
        }
    }
}

// The constants and functions of a module, the types they are declared with, and those of them it names.
pub(in crate::mocking::code) fn written(
    agent: &crate::mocking::code::lowering::Agent,
    lang: ScorerLang,
    orders: &[Vec<String>],
) -> (String, Option<String>, Vec<String>) {
    let mut declarations = Vec::new();
    if !agent.contracts.is_empty() && lang == ScorerLang::Python {
        declarations.push("from typing import Any, TypedDict".into());
    }
    let mut known = Vec::new();
    for (name, schema) in &agent.contracts {
        let kind = contract_type(schema, lang, name, orders, &mut declarations, &mut known);
        if &kind != name {
            declarations.push(if lang == ScorerLang::Python {
                format!("{name} = {kind}")
            } else {
                format!("type {name} = {kind};")
            });
        }
    }
    let types = if declarations.is_empty() {
        None
    } else {
        Some(
            declarations
                .iter()
                .map(|line| {
                    if lang == ScorerLang::Typescript {
                        format!("export {line}")
                    } else {
                        line.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    };
    let type_names: Vec<_> = declarations
        .iter()
        .filter_map(|line| {
            if let Some(class) = line.strip_prefix("class ") {
                return class.split_once('(').map(|(name, _)| name.to_string());
            }
            let line = line.strip_prefix("type ").unwrap_or(line);
            line.split_once(" = ").map(|(name, _)| name.to_string())
        })
        .collect();
    let names = library_names(lang, &agent.helpers);
    let mut functions = agent.functions.clone();
    for function in &mut functions {
        crate::mocking::code::lowering::code::rewrite(&mut function.body, &mut |value| {
            if let Expr::Name(name) = value
                && let Some((_, replacement)) = names.iter().find(|(old, _)| old == name)
            {
                *name = (*replacement).into();
            }
        });
    }
    let functions = functions
        .iter()
        .map(|item| function(item, lang, 4))
        .collect::<Vec<_>>()
        .join("\n");
    // constants the functions read by name stand above them
    let constants: String = (agent.constants.iter())
        .map(|(name, value)| match lang {
            ScorerLang::Python => format!("{name} = {}\n\n", expression(value, lang)),
            ScorerLang::Typescript => format!("const {name} = {};\n\n", expression(value, lang)),
        })
        .collect();
    let functions = format!("{constants}{functions}");
    // the types the functions name, which the module imports beside its runtime
    let named: Vec<String> = (type_names.into_iter())
        .filter(|name| crate::mocking::code::planning::mentions(&functions, name))
        .collect();
    (functions, types, named)
}
fn runtime_helpers(lang: ScorerLang, helpers: &[Helper]) -> String {
    let base = match lang {
        ScorerLang::Python => PYTHON,
        ScorerLang::Typescript => TYPESCRIPT,
    };
    let language = if lang == ScorerLang::Python {
        PY_LANGUAGE
    } else {
        TS_LANGUAGE
    };
    // a helper that draws from the random source sits with the samplers, the rest follow the runtime
    let text = |random: bool| -> String {
        (helpers.iter())
            .filter(|helper| helper.random == random)
            .map(|helper| {
                if random {
                    helper.text.trim_start_matches('\n')
                } else {
                    helper.text
                }
            })
            .collect()
    };
    // a runtime several helpers share comes last, once
    let shared = provider_runtimes(lang, helpers);
    format!(
        "{}\n{language}\n{}\n{shared}",
        base.replace("{samplers}\n", &text(true)),
        text(false),
    )
}

fn provider_runtimes(lang: ScorerLang, helpers: &[Helper]) -> String {
    let mut runtimes: Vec<crate::mocking::Runtime> = Vec::new();
    for runtime in helpers.iter().filter_map(|helper| helper.runtime) {
        if !runtimes.contains(&runtime) {
            runtimes.push(runtime);
        }
    }
    runtimes.iter().map(|runtime| (runtime.source)(lang, true)).collect()
}
