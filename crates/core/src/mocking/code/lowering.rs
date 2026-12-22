//! Lower domain expressions and execution scopes into generated functions.

use crate::mocking::{BinOp, Model, ScorerLang, UnaryOp};
use code::{Dependency, Expr, Op, Statement, Variable};
use serde_json::{Value as Json, json};
use std::collections::HashSet;

pub(crate) struct Agent {
    pub functions: Vec<code::Function>,
    // values the functions read by name, written once above them
    pub constants: Vec<(String, code::Expr)>,
    // the provider helpers the agent calls
    pub helpers: Vec<crate::mocking::Helper>,
    pub contracts: Vec<(String, Json)>,
    // the systems outside the agent that its tools reach, each a module of its own
    pub systems: Vec<Outside>,
}

/// A system outside an agent, as the module that stands in for it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outside {
    // the file the module is written to, without its extension
    pub module: String,
    // the name the agent reads the module by
    pub name: String,
    pub functions: Vec<code::Function>,
    pub constants: Vec<(String, code::Expr)>,
    // the constants a call changes, which hold whatever a call puts in them
    pub open: Vec<String>,
}

/// Code structure shared by the target emitters.
pub(crate) mod code {
    use crate::mocking::{BinOp, UnaryOp};
    use std::collections::HashSet;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub enum Dependency {
        Variable(String),
        Field(String, String),
        Child(String, String),
    }

    /// An operation of the language that generated code performs. Each language writes it in
    /// its own form where it has one, and calls a helper of the runtime where it has none.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Op {
        Abs,
        AgentResult,
        Arithmetic,
        Array,
        At,
        Boolean,
        Ceil,
        Chance,
        CheckType,
        Child,
        Clamp,
        Compose,
        Contains,
        Count,
        Details,
        Duration,
        Emissions,
        EndsWith,
        Equal,
        Extreme,
        Firings,
        Float,
        Floor,
        RepeatItems,
        FoldItems,
        Collect,
        Fold,
        Index,
        Join,
        Lazy,
        Len,
        Lower,
        Num,
        Pick,
        RandomText,
        Range,
        Read,
        Render,
        Replace,
        RequireArrivals,
        Round,
        Sample,
        SampleItems,
        ScoreSpan,
        Select,
        Sequence,
        Slice,
        Split,
        SplitPick,
        StartsWith,
        Text,
        Trim,
        Upper,
        Uuid,
        Value,
        Weighted,
    }

    impl Op {
        /// The name of the helper in the runtime text.
        pub fn name(self) -> &'static str {
            match self {
                Self::Abs => "_abs",
                Self::AgentResult => "_agent_result",
                Self::Arithmetic => "_arithmetic",
                Self::Array => "_array",
                Self::At => "_at",
                Self::Boolean => "_boolean",
                Self::Ceil => "_ceil",
                Self::Chance => "_chance",
                Self::CheckType => "_check_type",
                Self::Child => "_child",
                Self::Clamp => "_clamp",
                Self::Compose => "_compose",
                Self::Contains => "_contains",
                Self::Count => "_count",
                Self::Details => "_details",
                Self::Duration => "_duration",
                Self::Emissions => "_emissions",
                Self::EndsWith => "_ends_with",
                Self::Equal => "_equal",
                Self::Extreme => "_extreme",
                Self::Firings => "_firings",
                Self::Float => "_float",
                Self::Floor => "_floor",
                Self::RepeatItems => "_repeat_items",
                Self::FoldItems => "_fold_items",
                Self::Collect => "_collect_items",
                Self::Fold => "_fold",
                Self::Index => "_index",
                Self::Join => "_join",
                Self::Lazy => "_lazy",
                Self::Len => "_len",
                Self::Lower => "_lower",
                Self::Num => "_num",
                Self::Pick => "_pick",
                Self::RandomText => "_random_text",
                Self::Range => "_range",
                Self::Read => "_read",
                Self::Render => "_render",
                Self::Replace => "_replace",
                Self::RequireArrivals => "_require_arrivals",
                Self::Round => "_round",
                Self::Sample => "_sample",
                Self::SampleItems => "_sample_items",
                Self::ScoreSpan => "_score_span",
                Self::Select => "_select",
                Self::Sequence => "_sequence",
                Self::Slice => "_slice",
                Self::Split => "_split",
                Self::SplitPick => "_split_pick",
                Self::StartsWith => "_starts_with",
                Self::Text => "_text",
                Self::Trim => "_trim",
                Self::Upper => "_upper",
                Self::Uuid => "_uuid",
                Self::Value => "_value",
                Self::Weighted => "_weighted",
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum Expr {
        Name(String),
        /// An operation, where it stands as what is called.
        Op(Op),
        /// Where a constant was taken out of a function, while functions are compared.
        Hole,
        String(String),
        Number(String),
        Bool(bool),
        Null,
        Call {
            function: Box<Expr>,
            args: Vec<Expr>,
            keywords: Vec<(String, Expr)>,
        },
        New {
            class: String,
            args: Vec<Expr>,
        },
        Binary {
            left: Box<Expr>,
            op: BinOp,
            right: Box<Expr>,
        },
        Unary {
            op: UnaryOp,
            value: Box<Expr>,
        },
        Conditional {
            condition: Box<Expr>,
            yes: Box<Expr>,
            no: Box<Expr>,
        },
        Required(Box<Expr>),
        Member(Box<Expr>, String),
        Index(Box<Expr>, Box<Expr>),
        Slice {
            value: Box<Expr>,
            start: Option<Box<Expr>>,
            end: Option<Box<Expr>>,
        },
        Array(Vec<Expr>),
        Object(Vec<(String, Expr)>),
        Spread(Box<Expr>),
        Lambda {
            parameters: Vec<Parameter>,
            value: Box<Expr>,
        },
        Map {
            item: String,
            iterable: Box<Expr>,
            value: Box<Expr>,
        },
        Template(Vec<Expr>),
        Identity(Box<Expr>, Box<Expr>),
        Contains(Box<Expr>, Box<Expr>),
        /// Runtime reads retain their semantic dependency independently of syntax.
        Read {
            dependency: Dependency,
            value: Box<Expr>,
        },
    }
    impl From<&str> for Expr {
        fn from(value: &str) -> Self {
            Self::Name(value.into())
        }
    }
    impl From<String> for Expr {
        fn from(value: String) -> Self {
            Self::Name(value)
        }
    }
    impl Expr {
        pub fn string(value: impl Into<String>) -> Self {
            Self::String(value.into())
        }
        pub fn number(value: impl ToString) -> Self {
            Self::Number(value.to_string())
        }
        pub fn call(name: impl Into<Expr>, args: Vec<Expr>) -> Self {
            Self::Call {
                function: Box::new(name.into()),
                args,
                keywords: vec![],
            }
        }
        pub fn op(op: Op, args: Vec<Expr>) -> Self {
            Self::call(Self::Op(op), args)
        }
        /// The operation a value performs and what it is performed on.
        pub fn operation(&self) -> Option<(Op, &[Expr])> {
            match self {
                Self::Call { function, args, .. } => Some((function.as_op()?, args)),
                _ => None,
            }
        }
        /// The operation this is, where it stands as what is called.
        pub fn as_op(&self) -> Option<Op> {
            match self {
                Self::Op(op) => Some(*op),
                _ => None,
            }
        }
        /// The name what is called goes by: a function's own, or the runtime name of an operation.
        pub fn called(&self) -> Option<&str> {
            match self {
                Self::Name(name) => Some(name),
                Self::Op(op) => Some(op.name()),
                _ => None,
            }
        }
        pub fn member(self, name: impl Into<String>) -> Self {
            Self::Member(Box::new(self), name.into())
        }
        pub fn index(self, index: Expr) -> Self {
            Self::Index(Box::new(self), Box::new(index))
        }
        pub fn binary(self, op: BinOp, right: Expr) -> Self {
            Self::Binary {
                left: Box::new(self),
                op,
                right: Box::new(right),
            }
        }
        pub fn not(self) -> Self {
            Self::Unary {
                op: UnaryOp::Not,
                value: Box::new(self),
            }
        }
        pub fn lambda(self, parameters: Vec<Parameter>) -> Self {
            Self::Lambda {
                parameters,
                value: Box::new(self),
            }
        }
        pub fn lazy(self) -> Self {
            Self::op(Op::Lazy, vec![self.lambda(vec![])])
        }
        pub fn read(self, dependency: Dependency) -> Self {
            Self::Read {
                dependency,
                value: Box::new(self),
            }
        }
        /// How much is written in the expression, counted in its parts.
        pub fn size(&self) -> usize {
            let mut size = 0;
            self.visit(&mut |_| size += 1);
            size
        }
        pub fn references(&self) -> HashSet<Dependency> {
            let mut references = HashSet::new();
            self.visit(&mut |vertex| match vertex {
                Self::Name(name) => {
                    references.insert(Dependency::Variable(name.clone()));
                }
                Self::Read { dependency, .. } => {
                    references.insert(dependency.clone());
                }
                _ => {}
            });
            // Lambda and map locals are excluded by the traversal.
            references
        }
        fn visit(&self, visitor: &mut dyn FnMut(&Expr)) {
            visitor(self);
            match self {
                Self::Call {
                    function,
                    args,
                    keywords,
                } => {
                    function.visit(visitor);
                    for arg in args {
                        arg.visit(visitor);
                    }
                    for (_, arg) in keywords {
                        arg.visit(visitor);
                    }
                }
                Self::New { args, .. } | Self::Array(args) | Self::Template(args) => {
                    for arg in args {
                        arg.visit(visitor);
                    }
                }
                Self::Binary { left, right, .. }
                | Self::Index(left, right)
                | Self::Identity(left, right)
                | Self::Contains(left, right) => {
                    left.visit(visitor);
                    right.visit(visitor);
                }
                Self::Unary { value, .. } | Self::Member(value, _) | Self::Spread(value) | Self::Read { value, .. } => {
                    value.visit(visitor)
                }
                Self::Conditional { condition, yes, no } => {
                    condition.visit(visitor);
                    yes.visit(visitor);
                    no.visit(visitor);
                }
                Self::Slice { value, start, end } => {
                    value.visit(visitor);
                    for bound in [start, end].into_iter().flatten() {
                        bound.visit(visitor);
                    }
                }
                Self::Object(fields) => {
                    for (_, value) in fields {
                        value.visit(visitor);
                    }
                }
                Self::Lambda { parameters, value } => {
                    for parameter in parameters {
                        if let Some(default) = &parameter.default {
                            default.visit(visitor);
                        }
                    }
                    let locals: Vec<_> = parameters
                        .iter()
                        .flat_map(|p| {
                            if p.members.is_empty() {
                                vec![p.name.as_str()]
                            } else {
                                p.members.iter().map(String::as_str).collect()
                            }
                        })
                        .collect();
                    value.visit(&mut |vertex| {
                        if !matches!(vertex, Self::Name(name) if locals.contains(&name.as_str()))
                            && !matches!(vertex, Self::Read{dependency:Dependency::Field(name,_)|Dependency::Child(name,_)|Dependency::Variable(name),..} if locals.contains(&name.as_str())) {
                            visitor(vertex);
                        }
                    });
                }
                Self::Map { item, iterable, value } => {
                    iterable.visit(visitor);
                    value.visit(&mut |vertex| {
                        if !matches!(vertex, Self::Name(name) if name == item)
                            && !matches!(vertex, Self::Read{dependency:Dependency::Field(name,_)|Dependency::Child(name,_)|Dependency::Variable(name),..} if name == item) {
                            visitor(vertex);
                        }
                    });
                }
                _ => {}
            }
        }
    }

    /// Rewrite expressions bottom-up without rendering or parsing target code.
    pub fn rewrite_expr(value: &mut Expr, rewrite: &mut impl FnMut(&mut Expr)) {
        match value {
            Expr::Call {
                function,
                args,
                keywords,
            } => {
                rewrite_expr(function, rewrite);
                for arg in args {
                    rewrite_expr(arg, rewrite);
                }
                for (_, arg) in keywords {
                    rewrite_expr(arg, rewrite);
                }
            }
            Expr::New { args, .. } | Expr::Array(args) | Expr::Template(args) => {
                for arg in args {
                    rewrite_expr(arg, rewrite);
                }
            }
            Expr::Binary { left, right, .. }
            | Expr::Index(left, right)
            | Expr::Identity(left, right)
            | Expr::Contains(left, right) => {
                rewrite_expr(left, rewrite);
                rewrite_expr(right, rewrite);
            }
            Expr::Required(value)
            | Expr::Unary { value, .. }
            | Expr::Member(value, _)
            | Expr::Spread(value)
            | Expr::Read { value, .. } => rewrite_expr(value, rewrite),
            Expr::Conditional { condition, yes, no } => {
                rewrite_expr(condition, rewrite);
                rewrite_expr(yes, rewrite);
                rewrite_expr(no, rewrite);
            }
            Expr::Slice { value, start, end } => {
                rewrite_expr(value, rewrite);
                for bound in [start, end].into_iter().flatten() {
                    rewrite_expr(bound, rewrite);
                }
            }
            Expr::Object(fields) => {
                for (_, value) in fields {
                    rewrite_expr(value, rewrite);
                }
            }
            Expr::Lambda { parameters, value } => {
                for p in parameters {
                    if let Some(default) = &mut p.default {
                        rewrite_expr(default, rewrite);
                    }
                }
                rewrite_expr(value, rewrite);
            }
            Expr::Map { iterable, value, .. } => {
                rewrite_expr(iterable, rewrite);
                rewrite_expr(value, rewrite);
            }
            _ => {}
        }
        rewrite(value);
    }

    pub fn rewrite(body: &mut [Statement], rewrite: &mut impl FnMut(&mut Expr)) {
        for statement in body {
            match statement {
                Statement::Variable(Variable::Declare { value, .. })
                | Statement::Return(value)
                | Statement::Evaluate(value)
                | Statement::Raise(value) => rewrite_expr(value, rewrite),
                Statement::Variable(Variable::Assign { name, value }) => {
                    rewrite_expr(name, rewrite);
                    rewrite_expr(value, rewrite);
                }
                Statement::Function(function) => self::rewrite(&mut function.body, rewrite),
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                } => {
                    rewrite_expr(condition, rewrite);
                    self::rewrite(then_body, rewrite);
                    self::rewrite(else_body, rewrite);
                }
                Statement::Repeat { condition: count, body } | Statement::ForRange { count, body, .. } => {
                    rewrite_expr(count, rewrite);
                    self::rewrite(body, rewrite);
                }
                Statement::TraceScope { scope, body } => {
                    rewrite_expr(scope, rewrite);
                    self::rewrite(body, rewrite);
                }
            }
        }
    }

    /// Every name a body gives a value, wherever in it.
    pub fn declared(statements: &[Statement]) -> Vec<String> {
        let mut names = Vec::new();
        for statement in statements {
            match statement {
                Statement::Variable(Variable::Declare { name, .. }) => names.push(name.clone()),
                Statement::Function(function) => names.push(function.name.clone()),
                Statement::If {
                    then_body, else_body, ..
                } => {
                    names.extend(declared(then_body));
                    names.extend(declared(else_body));
                }
                Statement::ForRange { index, body, .. } => {
                    names.push(index.clone());
                    names.extend(declared(body));
                }
                Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } => names.extend(declared(body)),
                _ => {}
            }
        }
        names
    }

    pub fn references(statements: &[Statement]) -> HashSet<Dependency> {
        let mut refs = HashSet::new();
        let mut locals = HashSet::new();
        for statement in statements {
            match statement {
                Statement::Variable(Variable::Declare { name, value, .. }) => {
                    locals.insert(name.clone());
                    refs.extend(value.references());
                }
                Statement::Variable(Variable::Assign { name, value }) => {
                    refs.extend(name.references());
                    refs.extend(value.references());
                }
                Statement::Return(value) | Statement::Evaluate(value) | Statement::Raise(value) => {
                    refs.extend(value.references())
                }
                Statement::Function(function) => {
                    locals.insert(function.name.clone());
                    let mut captures = references(&function.body);
                    let params: HashSet<_> = function
                        .parameters
                        .iter()
                        .flat_map(|p| {
                            if p.members.is_empty() {
                                vec![p.name.clone()]
                            } else {
                                p.members.clone()
                            }
                        })
                        .collect();
                    captures.retain(|d| !bound(d, &params));
                    refs.extend(captures);
                    for p in &function.parameters {
                        if let Some(value) = &p.default {
                            refs.extend(value.references());
                        }
                    }
                }
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                } => {
                    refs.extend(condition.references());
                    refs.extend(references(then_body));
                    refs.extend(references(else_body));
                }
                Statement::ForRange { index, count, body } => {
                    refs.extend(count.references());
                    let mut captures = references(body);
                    captures.retain(|d| !bound(d, &HashSet::from([index.clone()])));
                    refs.extend(captures);
                }
                Statement::Repeat { condition: scope, body } | Statement::TraceScope { scope, body } => {
                    refs.extend(scope.references());
                    refs.extend(references(body));
                }
            }
        }
        refs.retain(|d| !bound(d, &locals));
        refs
    }
    fn bound(dependency: &Dependency, locals: &HashSet<String>) -> bool {
        match dependency {
            Dependency::Variable(name) | Dependency::Field(name, _) | Dependency::Child(name, _) => locals.contains(name),
        }
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Parameter {
        pub name: String,
        pub members: Vec<String>,
        pub annotation: Option<String>,
        pub default: Option<Expr>,
        pub keyword_only: bool,
    }

    impl Parameter {
        pub fn new(name: impl Into<String>) -> Self {
            Self {
                name: name.into(),
                ..Self::default()
            }
        }
        pub fn object(names: &[&str]) -> Self {
            Self {
                members: names.iter().map(|name| (*name).into()).collect(),
                ..Self::default()
            }
        }
        pub fn typed(mut self, annotation: impl Into<String>) -> Self {
            self.annotation = Some(annotation.into());
            self
        }
        pub fn with_default(mut self, value: impl Into<Expr>) -> Self {
            self.default = Some(value.into());
            self
        }
        pub fn keyword(mut self) -> Self {
            self.keyword_only = true;
            self
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum Variable {
        Declare {
            name: String,
            value: Expr,
            mutable: bool,
            annotation: Option<String>,
        },
        Assign {
            name: Expr,
            value: Expr,
        },
    }

    impl Variable {
        pub fn constant(name: impl Into<String>, value: impl Into<Expr>) -> Self {
            Self::Declare {
                name: name.into(),
                value: value.into(),
                mutable: false,
                annotation: None,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum Statement {
        Variable(Variable),
        Return(Expr),
        Evaluate(Expr),
        If {
            condition: Expr,
            then_body: Vec<Statement>,
            else_body: Vec<Statement>,
        },
        Repeat {
            condition: Expr,
            body: Vec<Statement>,
        },
        ForRange {
            index: String,
            count: Expr,
            body: Vec<Statement>,
        },
        TraceScope {
            scope: Expr,
            body: Vec<Statement>,
        },
        Raise(Expr),
        Function(Function),
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Function {
        pub name: String,
        pub parameters: Vec<Parameter>,
        pub returns: Option<String>,
        pub asynchronous: bool,
        pub exported: bool,
        pub body: Vec<Statement>,
        /// What the function is for, written above or inside it as the language has it.
        pub doc: Option<String>,
    }

    impl Function {
        pub fn new(name: impl Into<String>, parameters: Vec<Parameter>) -> Self {
            Self {
                name: name.into(),
                parameters,
                ..Self::default()
            }
        }
        /// Names explicitly owned by this function; nested function locals belong
        /// to their own scope.
        pub fn local_names(&self) -> Vec<&str> {
            let mut names = Vec::new();
            for parameter in &self.parameters {
                if parameter.members.is_empty() {
                    names.push(parameter.name.as_str());
                } else {
                    names.extend(parameter.members.iter().map(String::as_str));
                }
            }
            for statement in &self.body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => names.push(name.as_str()),
                    Statement::Function(function) => names.push(function.name.as_str()),
                    _ => {}
                }
            }
            names
        }
        pub fn declare(&mut self, name: &str, value: impl Into<Expr>) -> Result<(), String> {
            if self.local_names().contains(&name) {
                return Err(format!("duplicate binding {name:?} in function {:?}", self.name));
            }
            self.body.push(Statement::Variable(Variable::constant(name, value)));
            Ok(())
        }
    }
}

/// Provider function calls a consumer met and cannot run, each at its location.
pub(crate) type Unsupported = std::cell::RefCell<bts_lang::Diags>;

fn unsupported_call(
    function: &crate::mocking::Function,
    consumer: crate::mocking::Consumer,
    range: bts_lang::SrcRange,
) -> bts_lang::Diag {
    bts_lang::Diag {
        when: bts_lang::DiagPhase::Validation,
        what: format!("function `{}` is not supported by {}", function.name, consumer.name()),
        r#where: range,
    }
}

fn allocate(base: &str, role: &str, lang: ScorerLang, used: &mut HashSet<String>) -> String {
    let mut stem = crate::mocking::code::planning::identifier_stem(base).unwrap_or_else(|| "activity".into());
    if stem.starts_with(|c: char| c.is_ascii_digit()) {
        stem = format!("activity_{stem}");
    }
    let words = if role.is_empty() { stem } else { format!("{stem}_{role}") };
    let name = match lang {
        ScorerLang::Python => words,
        ScorerLang::Typescript => {
            let mut words = words.split('_');
            let mut name = words.next().unwrap().to_owned();
            for word in words {
                let mut letters = word.chars();
                if let Some(first) = letters.next() {
                    name.push(first.to_ascii_uppercase());
                    name.extend(letters);
                }
            }
            name
        }
    };
    let mut candidate = name.clone();
    let mut suffix = 2;
    while !used.insert(candidate.clone()) {
        candidate = match lang {
            ScorerLang::Python => format!("{name}_{suffix}"),
            ScorerLang::Typescript => format!("{name}{suffix}"),
        };
        suffix += 1;
    }
    candidate
}

fn random_name(lang: ScorerLang) -> &'static str {
    match lang {
        ScorerLang::Python => "random_source",
        ScorerLang::Typescript => "randomSource",
    }
}

// the names an agent's own values and functions may not take
pub(super) fn reserved() -> HashSet<String> {
    "context ExecutionContext systems input random run run_details runDetails run_traced runTraced logger random_source randomSource root scope range len str int bool float type isinstance abs object print None True False def class return for while if else elif in is not and or lambda yield import from as with try except finally pass break continue global nonlocal assert del raise await async match case function const let var new this null true false switch default export extends super typeof void delete throw catch do of enum implements interface package private protected public static arguments eval item_at trim_text format_value duration_seconds checked_number validate_input count_tokens as_list new_uuid sample_range step_history fold_items agent_result slice_items length_of as_count values_equal calculate require_arrivals group_arrivals join_firings joinFirings select_option weighted_option as_number as_boolean as_integer itemAt trimText formatValue durationSeconds checkedNumber validateInput countTokens asList newUuid sampleRange stepHistory foldItems agentResult sliceItems lengthOf asCount valuesEqual requireArrivals groupArrivals selectOption weightedOption asNumber asBoolean asInteger remainder divide parse_input parseInput round_down round_up round_number absolute clamp roundDown roundUp roundNumber seed seeded trace trace_of traceOf standing copy_of copyOf round_currency roundCurrency"
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

mod planned;

/// The functions of an agent, printed from its plan.
pub(crate) fn agent(
    model: &Model,
    agent: &crate::mocking::WalkedAgent,
    lang: ScorerLang,
    traced: bool,
    unsupported: &Unsupported,
) -> Result<Agent, String> {
    let (defaults, choices) =
        crate::providers::agent::lowering::parameters(&model.walked.graph, agent.vertex, &[]).map_err(|e| e.diag().what)?;
    let mut agent = assemble(model, lang, false, &|told| {
        planned::body(model, agent, lang, told, unsupported)
    })?;
    if defaults.as_object().is_some_and(|values| !values.is_empty()) {
        inject_parameters(&mut agent, lang, &defaults, &choices)?;
    }
    if !traced {
        untraced(&mut agent.functions);
    }
    if !agent.systems.is_empty() {
        inject_systems(&mut agent, lang)?;
    }
    Ok(agent)
}

fn context_start(function: &code::Function) -> Result<usize, String> {
    function
        .body
        .iter()
        .position(|statement| {
            matches!(statement,Statement::Variable(Variable::Declare {
            value:Expr::New{class,..},..
        }) if class=="ExecutionContext")
        })
        .map(|i| i + 1)
        .ok_or_else(|| "agent needs a run context".to_owned())
}

fn inject_parameters(agent: &mut Agent, lang: ScorerLang, defaults: &Json, choices: &Json) -> Result<(), String> {
    fn literal(value: &Json) -> Expr {
        match value {
            Json::Null => Expr::Null,
            Json::Number(n) => Expr::number(n),
            Json::String(s) => Expr::string(s),
            Json::Bool(b) => Expr::Bool(*b),
            Json::Array(items) => Expr::Array(items.iter().map(literal).collect()),
            Json::Object(fields) => Expr::Object(fields.iter().map(|(k, v)| (k.clone(), literal(v))).collect()),
        }
    }
    let mut parameter = code::Parameter::new("parameters").with_default(Expr::Null);
    if lang == ScorerLang::Typescript {
        parameter = parameter.typed("Record<string, unknown> | null");
    }
    for function in &mut agent.functions {
        let details = function.name == details_name(lang);
        if !details && !matches!(function.name.as_str(), "run" | "run_traced" | "runTraced") {
            continue;
        }
        let input = function
            .parameters
            .iter()
            .position(|p| p.name == "input")
            .ok_or("agent has no input")?;
        function.parameters.insert(input + 1, parameter.clone());
        if details {
            let at = context_start(function)?;
            function.body.insert(
                at,
                Statement::Evaluate(Expr::call(
                    Expr::from("context").member("configure"),
                    vec![literal(defaults), literal(choices), "parameters".into()],
                )),
            );
        } else {
            code::rewrite(&mut function.body, &mut |expr| {
                if let Expr::Call { function, args, .. } = expr
                    && matches!(&**function,Expr::Name(name) if name==details_name(lang))
                {
                    args.insert(1, "parameters".into());
                }
            });
        }
    }
    Ok(())
}

// overrides last so positional calls still work
fn inject_systems(agent: &mut Agent, lang: ScorerLang) -> Result<(), String> {
    use code::{Parameter, Variable};
    let python = lang == ScorerLang::Python;
    let parameter = if python {
        Parameter::new("systems").keyword().with_default(Expr::Null)
    } else {
        let fields = agent
            .systems
            .iter()
            .map(|s| {
                let methods = s
                    .functions
                    .iter()
                    .map(|f| format!("{:?}", f.name))
                    .collect::<Vec<_>>()
                    .join(" | ");
                format!("{}?: Pick<{}.System, {}>", s.name, s.name, methods)
            })
            .collect::<Vec<_>>()
            .join(", ");
        Parameter::new("systems")
            .typed(format!("{{ {fields} }}"))
            .with_default(Expr::Object(vec![]))
    };
    let details_parameters = agent
        .functions
        .iter()
        .find(|f| f.name == details_name(lang))
        .ok_or("missing agent entry point")?
        .parameters
        .len();
    for function in &mut agent.functions {
        code::rewrite(&mut function.body, &mut |expr| {
            if let Expr::Member(base, _) = expr
                && let Expr::Name(name) = &**base
                && agent.systems.iter().any(|system| system.name == *name)
            {
                **base = Expr::call(
                    Expr::from("context").member("system"),
                    vec![Expr::string(name), Expr::from(name.as_str())],
                );
            }
        });
        if function.name == details_name(lang) {
            function.parameters.push(parameter.clone());
            let at = context_start(function)?;
            function.body.insert(
                at,
                Statement::Variable(Variable::Assign {
                    name: Expr::from("context").member("systems"),
                    value: "systems".into(),
                }),
            );
        } else if matches!(function.name.as_str(), "run" | "run_traced" | "runTraced") {
            function.parameters.push(parameter.clone());
            code::rewrite(&mut function.body, &mut |expr| {
                if let Expr::Call {
                    function,
                    args,
                    keywords,
                } = expr
                    && matches!(&**function,Expr::Name(name) if name==details_name(lang))
                {
                    if python {
                        keywords.push(("systems".into(), "systems".into()));
                    } else {
                        if args.len() < details_parameters {
                            args.push(Expr::Null);
                        }
                        args.push("systems".into());
                    }
                }
            });
        }
    }
    Ok(())
}

/// Takes the logger out of an agent's functions, for a target that keeps no trace.
fn untraced(functions: &mut Vec<code::Function>) {
    functions.retain(|function| !matches!(function.name.as_str(), "run_traced" | "runTraced"));
    let logger = |value: &Expr| matches!(value, Expr::Name(name) if name == "logger");
    for function in functions {
        function.parameters.retain(|parameter| parameter.name != "logger");
        code::rewrite(&mut function.body, &mut |value| match value {
            Expr::Call { args, keywords, .. } => {
                args.retain(|arg| !logger(arg));
                keywords.retain(|(_, value)| !logger(value));
            }
            Expr::New { args, .. } => args.retain(|arg| !logger(arg)),
            _ => {}
        });
    }
}

fn read_field(frame: Expr, key: &str, direct: bool) -> Expr {
    let value = if direct {
        frame.clone().member(key)
    } else {
        Expr::op(Op::Read, vec![frame.clone(), Expr::string(key)])
    };
    if let Expr::Name(name) = frame {
        value.read(Dependency::Field(name, key.into()))
    } else {
        value
    }
}
// What an emitter hands on: the name of the entry span, what the entry function does, and the
// values that took a number only because another scope already used their name.
struct Body {
    name: String,
    statements: Vec<Statement>,
    numbered: Vec<(String, String)>,
    // the functions of steps written once in a definition, one group for each such step
    twins: Vec<Twins>,
    // what an instance is handed that is written out in full, such as a sentence, under the name it is kept by
    constants: Vec<(String, Expr)>,
    // the systems the agent's tools call
    mocked: Vec<Mocked>,
}

// The functions of one step that a definition writes once, one for each instance of the definition.
struct Twins {
    functions: Vec<String>,
    // What the instances read as constants from where each stands, such as the fields of a brief
    // beside it: the name it is passed under, and the value for each function.
    passed: Vec<(String, Vec<Expr>)>,
    // a name for each function that tells its instance from the others, when the graphs around them have one
    told: Vec<String>,
}

// A step written once in a definition runs once for each instance of the definition, and each run
// is printed as a function. They are one function, as a person would write it, when they differ
// only in the names of what they are passed and in constants each instance reads from where it
// stands. Such a constant becomes a parameter under the name the definition reads it by.
// Returns the names among `named` that the calls now pass.
fn share(functions: &mut Vec<code::Function>, twins: &[Twins], named: &[(String, Expr)], lang: ScorerLang) -> Vec<String> {
    let mut handed = Vec::new();
    // a function as it reads with its parameters known by their place, and its constants taken out in order
    // each name a body gives a value, in the order they are given one
    fn given(body: &mut [Statement], each: &mut impl FnMut(&mut String)) {
        for statement in body {
            match statement {
                Statement::Variable(Variable::Declare { name, .. }) => each(name),
                Statement::If {
                    then_body, else_body, ..
                } => {
                    given(then_body, each);
                    given(else_body, each);
                }
                Statement::ForRange { index, body, .. } => {
                    each(index);
                    given(body, each);
                }
                Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } => given(body, each),
                _ => {}
            }
        }
    }
    // A function as it reads under the names another gives its parameters and its own values, since
    // what a function calls them is not part of how it reads. Its constants are taken out in order
    // when `blank`. There is none when the two take or give a different number of values.
    let read_as = |function: &code::Function, like: &code::Function, blank: bool| -> Option<(code::Function, Vec<Expr>)> {
        let mut function = function.clone();
        let names = |function: &mut code::Function| {
            let mut names: Vec<String> = function.parameters.iter().map(|parameter| parameter.name.clone()).collect();
            let taken = names.len();
            given(&mut function.body, &mut |name| {
                if !names[taken..].contains(name) {
                    names.push(name.clone());
                }
            });
            (taken, names)
        };
        let (taken, own) = names(&mut function);
        let (takes, theirs) = names(&mut like.clone());
        if taken != takes || own.len() != theirs.len() {
            return None;
        }
        let renamed = |name: &str| own.iter().position(|known| known == name).map(|index| theirs[index].clone());
        // a name the other gives a value would read as that value where this one reads something else by it
        let mut clash = false;
        code::rewrite(&mut function.body, &mut |found| {
            let name = match found {
                Expr::Name(name) => name,
                Expr::Read { dependency, .. } => {
                    let (Dependency::Variable(name) | Dependency::Field(name, _) | Dependency::Child(name, _)) = dependency;
                    name
                }
                _ => return,
            };
            match renamed(name) {
                Some(new) => *name = new,
                None => clash |= theirs.contains(name),
            }
        });
        if clash {
            return None;
        }
        given(&mut function.body, &mut |name| {
            if let Some(new) = renamed(name) {
                *name = new;
            }
        });
        for (parameter, new) in function.parameters.iter_mut().zip(&theirs) {
            parameter.name = new.clone();
        }
        function.name = like.name.clone();
        let mut constants = Vec::new();
        if blank {
            code::rewrite(&mut function.body, &mut lift(&mut constants, named));
        }
        Some((function, constants))
    };
    // a function with each constant it writes replaced by what stands at its place
    let fill = |function: &mut code::Function, places: &[Expr]| {
        code::rewrite(&mut function.body, &mut lift(&mut Vec::new(), named));
        let mut place = 0;
        code::rewrite(&mut function.body, &mut |found| {
            if matches!(found, Expr::Hole) {
                *found = places[place].clone();
                place += 1;
            }
        });
    };
    fn text(value: &Expr) -> Option<&str> {
        match value {
            Expr::String(text) | Expr::Number(text) => Some(text),
            _ => None,
        }
    }
    // The constants at one place, one for each function, written from what the instances are
    // passed: the value itself, or a string with the value inside it.
    fn written(
        constants: &[&Expr],
        passed: &[(String, Vec<&Expr>)],
        named: &[(String, Expr)],
        used: &mut Vec<usize>,
    ) -> Option<Expr> {
        // a constant kept under a name is the same wherever it is written out
        fn whole<'v>(value: &'v Expr, named: &'v [(String, Expr)]) -> &'v Expr {
            match value {
                Expr::Name(name) => (named.iter().find(|(known, _)| known == name)).map_or(value, |(_, value)| value),
                value => value,
            }
        }
        let same = |left: &Expr, right: &Expr| whole(left, named) == whole(right, named);
        if constants.iter().all(|constant| same(constant, constants[0])) {
            return Some(constants[0].clone());
        }
        for (index, (name, values)) in passed.iter().enumerate() {
            if constants.iter().zip(values).all(|(constant, value)| same(constant, value)) {
                used.push(index);
                return Some(Expr::Name(name.clone()));
            }
        }
        // a list or an object that differs inside is written from what differs in it
        let inside = |items: Vec<Vec<&Expr>>, used: &mut Vec<usize>| -> Option<Vec<Expr>> {
            let mut tried = used.clone();
            let items: Option<Vec<Expr>> = (0..items[0].len())
                .map(|place| {
                    let each: Vec<&Expr> = items.iter().map(|items| items[place]).collect();
                    written(&each, passed, named, &mut tried)
                })
                .collect();
            *used = tried;
            items
        };
        match constants[0] {
            Expr::Array(first) => {
                let lists: Vec<Vec<&Expr>> = (constants.iter())
                    .map(|constant| match constant {
                        Expr::Array(items) if items.len() == first.len() => Some(items.iter().collect()),
                        _ => None,
                    })
                    .collect::<Option<_>>()?;
                return inside(lists, used).map(Expr::Array);
            }
            Expr::Object(first) => {
                let objects: Vec<Vec<&Expr>> = (constants.iter())
                    .map(|constant| match constant {
                        Expr::Object(fields) if fields.iter().map(|(key, _)| key).eq(first.iter().map(|(key, _)| key)) => {
                            Some(fields.iter().map(|(_, value)| value).collect())
                        }
                        _ => None,
                    })
                    .collect::<Option<_>>()?;
                let values = inside(objects, used)?;
                return Some(Expr::Object(first.iter().map(|(key, _)| key.clone()).zip(values).collect()));
            }
            _ => {}
        }
        // a string that differs only where a value passed as a string stands inside it
        let strings: Vec<&str> = (constants.iter())
            .map(|constant| match constant {
                Expr::String(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Option<_>>()?;
        for (index, (name, values)) in passed.iter().enumerate() {
            if !values
                .iter()
                .all(|value| matches!(value, Expr::String(inner) if !inner.is_empty()))
            {
                continue;
            }
            let inner: Vec<&str> = values.iter().filter_map(|value| text(value)).collect();
            for (start, _) in strings[0].match_indices(inner[0]) {
                let before = &strings[0][..start];
                let rest: Option<Vec<Expr>> = (strings.iter().zip(&inner))
                    .map(|(string, inner)| {
                        let after = string.strip_prefix(before)?.strip_prefix(inner)?;
                        Some(Expr::String(after.to_owned()))
                    })
                    .collect();
                let Some(rest) = rest else { continue };
                let mut tried = used.clone();
                tried.push(index);
                let Some(after) = written(&rest.iter().collect::<Vec<_>>(), passed, named, &mut tried) else {
                    continue;
                };
                *used = tried;
                // the text around the value, with the value standing in it
                let mut parts = Vec::new();
                if !before.is_empty() {
                    parts.push(Expr::String(before.to_owned()));
                }
                parts.push(Expr::Name(name.clone()));
                match after {
                    Expr::String(text) if text.is_empty() => {}
                    Expr::Template(rest) => parts.extend(rest),
                    after => parts.push(after),
                }
                return Some(match parts.as_slice() {
                    [Expr::Name(_)] => parts.remove(0),
                    _ => Expr::Template(parts),
                });
            }
        }
        None
    }
    // a name that was given a constant and is now passed under the same name needs no line of its own
    fn passes(body: &mut Vec<Statement>) {
        body.retain(|statement| {
            !matches!(statement, Statement::Variable(Variable::Declare { name, value: Expr::Name(value), .. }) if name == value)
        });
        for statement in body {
            match statement {
                Statement::If {
                    then_body, else_body, ..
                } => {
                    passes(then_body);
                    passes(else_body);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    passes(body)
                }
                _ => {}
            }
        }
    }
    // each result a body keeps of a call to a function by name: the name it is kept under, and the function
    // a function handed a renamed result takes it under the same name
    fn carry(functions: &mut [code::Function], mut renames: Vec<(usize, Vec<(String, String)>)>) {
        while let Some((at, renamed)) = renames.pop() {
            let function = &mut functions[at];
            let renamed: Vec<(String, String)> = (renamed.into_iter())
                .filter(|(_, new)| !function.local_names().contains(&new.as_str()) && !declares(&function.body, new))
                .collect();
            let new = |name: &str| renamed.iter().find(|(old, _)| old == name).map(|(_, new)| new.clone());
            for parameter in &mut function.parameters {
                if let Some(new) = new(&parameter.name) {
                    parameter.name = new;
                }
            }
            given(&mut function.body, &mut |name| {
                if let Some(new) = new(name) {
                    *name = new;
                }
            });
            let mut handed_on: Vec<(String, usize, String)> = Vec::new();
            code::rewrite(&mut function.body, &mut |found| match found {
                Expr::Name(name) => {
                    if let Some(new) = new(name) {
                        *name = new;
                    }
                }
                Expr::Read { dependency, .. } => {
                    let (Dependency::Variable(name) | Dependency::Field(name, _) | Dependency::Child(name, _)) = dependency;
                    if let Some(new) = new(name) {
                        *name = new;
                    }
                }
                Expr::Call { function, args, .. } => {
                    if let Some(called) = function.called() {
                        for (place, arg) in args.iter().enumerate() {
                            if let Expr::Name(name) = arg
                                && renamed.iter().any(|(_, new)| new == name)
                            {
                                handed_on.push((called.to_owned(), place, name.clone()));
                            }
                        }
                    }
                }
                _ => {}
            });
            for (called, place, name) in handed_on {
                let Some(next) = functions.iter().position(|function| function.name == called) else {
                    continue;
                };
                let old = renamed.iter().find(|(_, new)| *new == name).map(|(old, _)| old.clone());
                let takes = functions[next].parameters.get(place).map(|parameter| parameter.name.clone());
                if let (Some(old), true) = (takes.filter(|takes| Some(takes) == old.as_ref()), next != at) {
                    renames.push((next, vec![(old, name)]));
                }
            }
        }
    }
    fn kept_calls(body: &[Statement], each: &mut impl FnMut(&str, &str)) {
        for statement in body {
            match statement {
                Statement::Variable(Variable::Declare {
                    name,
                    value: Expr::Call { function, .. },
                    ..
                }) => {
                    if let Some(called) = function.called() {
                        each(name, called);
                    }
                }
                Statement::Variable(Variable::Assign {
                    name: Expr::Name(name),
                    value: Expr::Call { function, .. },
                    ..
                }) => {
                    if let Some(called) = function.called() {
                        each(name, called);
                    }
                }
                Statement::If {
                    then_body, else_body, ..
                } => {
                    kept_calls(then_body, each);
                    kept_calls(else_body, each);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    kept_calls(body, each)
                }
                _ => {}
            }
        }
    }
    // whether a name is given a value anywhere inside a body
    fn declares(body: &[Statement], name: &str) -> bool {
        body.iter().any(|statement| match statement {
            Statement::Variable(Variable::Declare { name: declared, .. }) => declared == name,
            Statement::If {
                then_body, else_body, ..
            } => declares(then_body, name) || declares(else_body, name),
            Statement::ForRange { index, body, .. } => index == name || declares(body, name),
            Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } => declares(body, name),
            _ => false,
        })
    }
    let annotation = |values: &[&Expr]| -> Option<&'static str> {
        let python = lang == ScorerLang::Python;
        Some(match values[0] {
            Expr::String(_) => {
                if python {
                    "str"
                } else {
                    "string"
                }
            }
            Expr::Bool(_) => {
                if python {
                    "bool"
                } else {
                    "boolean"
                }
            }
            Expr::Number(_) if !python => "number",
            Expr::Number(_)
                if values
                    .iter()
                    .all(|value| text(value).is_some_and(|text| text.parse::<i128>().is_ok())) =>
            {
                "int"
            }
            Expr::Number(_) => "int | float",
            Expr::Object(_) if python => "dict",
            Expr::Object(_) => "Record<string, unknown>",
            Expr::Array(_) if python => "list",
            Expr::Array(_) => "unknown[]",
            _ => return None,
        })
    };
    // merging the functions of an inner step makes the functions of the step around it alike, so go iteration again
    loop {
        let mut changed = false;
        for group in twins {
            let present: Vec<usize> = (0..group.functions.len())
                .filter(|index| functions.iter().any(|function| function.name == group.functions[*index]))
                .collect();
            let found = |index: usize| functions.iter().find(|function| function.name == group.functions[index]);
            let Some(kept) = present.first().copied() else { continue };
            let plain = |function: &code::Function| {
                (function.parameters.iter()).all(|parameter| parameter.default.is_none() && !parameter.keyword_only)
            };
            if !found(kept).is_some_and(plain) {
                continue;
            }
            // the functions that read as the first does once constants are set aside
            let Some(first) = found(kept) else { continue };
            let shapes: Vec<(usize, code::Function, Vec<Expr>)> = (present.iter())
                .filter_map(|index| Some((*index, read_as(found(*index)?, first, true)?)))
                .map(|(index, (shape, constants))| (index, shape, constants))
                .collect();
            let alike: Vec<&(usize, code::Function, Vec<Expr>)> =
                shapes.iter().filter(|(_, shape, _)| *shape == shapes[0].1).collect();
            let passed: Vec<(String, Vec<&Expr>)> = (group.passed.iter())
                .map(|(name, values)| (name.clone(), alike.iter().map(|(index, ..)| &values[*index]).collect()))
                .collect();
            // what a kept constant holds says what kind of value its parameter takes
            let holds = |value: &'_ Expr| -> Expr {
                match value {
                    Expr::Name(name) => (named.iter().find(|(known, _)| known == name))
                        .map_or_else(|| value.clone(), |(_, value)| value.clone()),
                    value => value.clone(),
                }
            };
            let mut used = Vec::new();
            let places: Option<Vec<Expr>> = (0..shapes[0].2.len())
                .map(|place| {
                    let constants: Vec<&Expr> = alike.iter().map(|(_, _, constants)| &constants[place]).collect();
                    written(&constants, &passed, named, &mut used)
                })
                .collect();
            used.sort_unstable();
            used.dedup();
            // a name the function already gives a value of its own cannot be passed to it
            let taken = |name: &str| {
                let Some((function, places)) = found(kept).zip(places.as_ref()) else {
                    return true;
                };
                let mut function = function.clone();
                fill(&mut function, places);
                passes(&mut function.body);
                function.local_names().contains(&name) || declares(&function.body, name)
            };
            let (merged, places, used): (Vec<usize>, Option<Vec<Expr>>, Vec<usize>) = match places.clone() {
                Some(places) if alike.len() > 1 && !used.iter().any(|index| taken(&passed[*index].0)) => {
                    (alike.iter().map(|(index, ..)| *index).collect(), Some(places), used)
                }
                // otherwise the ones that read the same to the letter
                _ => {
                    let same = (present.iter().copied())
                        .filter(|index| {
                            found(*index).is_some_and(|function| {
                                read_as(function, first, false).is_some_and(|(shape, _)| shape == *first)
                            })
                        })
                        .collect();
                    (same, None, Vec::new())
                }
            };
            if merged.len() < 2 {
                continue;
            }
            changed = true;
            let name = group.functions[kept].clone();
            // each call passes what its own instance read
            let calls: Vec<(String, Vec<Expr>)> = (merged.iter())
                .map(|index| {
                    let given = used.iter().map(|entry| group.passed[*entry].1[*index].clone()).collect();
                    (group.functions[*index].clone(), given)
                })
                .collect();
            for (_, given) in &calls {
                for value in given {
                    if let Expr::Name(name) = value
                        && named.iter().any(|(known, _)| known == name)
                        && !handed.contains(name)
                    {
                        handed.push(name.clone());
                    }
                }
            }
            functions.retain(|function| function.name == name || !calls.iter().any(|(dropped, _)| *dropped == function.name));
            if let Some(function) = functions.iter_mut().find(|function| function.name == name) {
                if let Some(places) = places {
                    fill(function, &places);
                    passes(&mut function.body);
                }
                for entry in &used {
                    let (parameter, values) = &passed[*entry];
                    let parameter = code::Parameter::new(parameter.clone());
                    let values: Vec<Expr> = values.iter().map(|value| holds(value)).collect();
                    function
                        .parameters
                        .push(match annotation(&values.iter().collect::<Vec<_>>()) {
                            Some(annotation) => parameter.typed(annotation),
                            None => parameter,
                        });
                }
            }
            // A function that calls the one function for several instances keeps each result under
            // the name that tells its instance apart, where it had only a number to tell them by.
            let mut renames: Vec<(usize, Vec<(String, String)>)> = Vec::new();
            for (at, function) in functions.iter().enumerate().filter(|_| !group.told.is_empty()) {
                let mut results: Vec<(String, usize)> = Vec::new();
                kept_calls(&function.body, &mut |result, called| {
                    if let Some(index) = group.functions.iter().position(|known| known == called)
                        && calls.iter().any(|(known, _)| known == called)
                    {
                        results.push((result.to_owned(), index));
                    }
                });
                let Some((base, _)) = results.iter().find(|(_, index)| *index == kept) else {
                    continue;
                };
                let renamed: Vec<(String, String)> = (results.iter())
                    .map(|(result, index)| {
                        let told = &group.told[*index];
                        let new = match lang {
                            ScorerLang::Python => format!("{told}_{base}"),
                            ScorerLang::Typescript => format!("{told}{}{}", base[..1].to_uppercase(), &base[1..]),
                        };
                        (result.clone(), new)
                    })
                    .collect();
                let apart = (0..renamed.len()).all(|index| {
                    (renamed[..index].iter()).all(|(old, new)| *old != renamed[index].0 && *new != renamed[index].1)
                });
                if results.len() > 1 && apart {
                    renames.push((at, renamed));
                }
            }
            carry(functions, renames);
            for function in functions.iter_mut() {
                code::rewrite(&mut function.body, &mut |found| {
                    if let Expr::Call { function, args, .. } = found
                        && let Expr::Name(called) = &mut **function
                        && let Some((_, given)) = calls.iter().find(|(known, _)| known == called)
                    {
                        *called = name.clone();
                        args.extend(given.iter().cloned());
                    }
                });
            }
        }
        if !changed {
            break;
        }
    }
    // Functions left apart are told apart by the graph each runs in, which says more than a number.
    for group in twins.iter().filter(|group| !group.told.is_empty()) {
        let present: Vec<usize> = (0..group.functions.len())
            .filter(|index| functions.iter().any(|function| function.name == group.functions[*index]))
            .collect();
        let Some(base) = group.functions.first() else { continue };
        if present.len() < 2 {
            continue;
        }
        let renamed: Vec<(String, String)> = (present.iter())
            .map(|index| {
                let told = &group.told[*index];
                let new = match lang {
                    ScorerLang::Python => format!("{told}_{base}"),
                    ScorerLang::Typescript => format!("{told}{}{}", base[..1].to_uppercase(), &base[1..]),
                };
                (group.functions[*index].clone(), new)
            })
            .collect();
        let free = renamed.iter().enumerate().all(|(index, (_, new))| {
            !reserved().contains(new)
                && !functions.iter().any(|function| function.name == *new)
                && renamed[..index].iter().all(|(_, other)| other != new)
        });
        if !free {
            continue;
        }
        // a function that calls several of them keeps each result under the same telling name
        let mut renames: Vec<(usize, Vec<(String, String)>)> = Vec::new();
        for (at, function) in functions.iter().enumerate() {
            let mut results: Vec<(String, usize)> = Vec::new();
            kept_calls(&function.body, &mut |result, called| {
                if let Some(index) = group.functions.iter().position(|known| known == called) {
                    results.push((result.to_owned(), index));
                }
            });
            let renamed: Vec<(String, String)> = (results.iter())
                .map(|(result, index)| {
                    let told = &group.told[*index];
                    let new = match lang {
                        ScorerLang::Python => format!("{told}_{base}_result"),
                        ScorerLang::Typescript => format!("{told}{}{}Result", base[..1].to_uppercase(), &base[1..]),
                    };
                    (result.clone(), new)
                })
                .collect();
            let apart = (0..renamed.len())
                .all(|index| (renamed[..index].iter()).all(|(old, new)| *old != renamed[index].0 && *new != renamed[index].1));
            if results.len() > 1 && apart {
                renames.push((at, renamed));
            }
        }
        carry(functions, renames);
        for function in functions.iter_mut() {
            if let Some((_, new)) = renamed.iter().find(|(old, _)| *old == function.name) {
                function.name = new.clone();
            }
            code::rewrite(&mut function.body, &mut |found| {
                if let Expr::Name(name) = found
                    && let Some((_, new)) = renamed.iter().find(|(old, _)| old == name)
                {
                    *name = new.clone();
                }
            });
        }
    }
    handed
}

// Lifts out each constant a body writes, in the order they stand: a value written out in full, down
// to a whole list or object with nothing read inside it, or the name of a constant in `named`.
fn lift<'a>(constants: &'a mut Vec<Expr>, named: &'a [(String, Expr)]) -> impl FnMut(&mut Expr) + 'a {
    let lifted = |value: &Expr| matches!(value, Expr::Hole);
    move |found| {
        let whole = match found {
            Expr::String(_) | Expr::Number(_) | Expr::Bool(_) => true,
            Expr::Name(name) => named.iter().any(|(known, _)| known == name),
            // what is inside was lifted first, so a list or an object of only constants takes them back
            Expr::Array(items) => {
                let inside = items.iter().filter(|item| lifted(item)).count();
                let whole = items.iter().all(|item| lifted(item) || matches!(item, Expr::Null));
                if whole {
                    let mut taken = constants.split_off(constants.len() - inside).into_iter();
                    for item in items.iter_mut().filter(|item| lifted(item)) {
                        *item = taken.next().expect("one constant was lifted for each place");
                    }
                }
                whole
            }
            Expr::Object(fields) => {
                let inside = fields.iter().filter(|(_, value)| lifted(value)).count();
                let whole = fields.iter().all(|(_, value)| lifted(value) || matches!(value, Expr::Null));
                if whole {
                    let mut taken = constants.split_off(constants.len() - inside).into_iter();
                    for (_, value) in fields.iter_mut().filter(|(_, value)| lifted(value)) {
                        *value = taken.next().expect("one constant was lifted for each place");
                    }
                }
                whole
            }
            _ => false,
        };
        if whole {
            constants.push(std::mem::replace(found, Expr::Hole));
        }
    }
}

// A name declared empty and given a value once, where everything that reads it follows, is
// declared where it is given the value. Such a name holds nothing before, so it needs no empty
// start. A function that reads the name reads it where the function is called.
fn given_once(body: &mut Vec<Statement>) {
    fn each<'b>(body: &'b [Statement], visit: &mut dyn FnMut(&'b Statement)) {
        for statement in body {
            visit(statement);
            match statement {
                Statement::If {
                    then_body, else_body, ..
                } => {
                    each(then_body, visit);
                    each(else_body, visit);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    each(body, visit)
                }
                Statement::Function(function) => each(&function.body, visit),
                _ => {}
            }
        }
    }
    // some statements without the functions they declare
    fn outside(body: &[Statement]) -> Vec<Statement> {
        (body.iter())
            .filter(|statement| !matches!(statement, Statement::Function(_)))
            .cloned()
            .map(|mut statement| {
                match &mut statement {
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        *then_body = outside(then_body);
                        *else_body = outside(else_body);
                    }
                    Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                        *body = outside(body)
                    }
                    _ => {}
                }
                statement
            })
            .collect()
    }
    fn names(body: &[Statement], name: &str) -> usize {
        let mut named = 0;
        code::rewrite(&mut body.to_vec(), &mut |found| {
            named += usize::from(matches!(found, Expr::Name(read) if read == name));
        });
        named
    }
    fn gives(statement: &Statement, name: &str) -> bool {
        matches!(statement, Statement::Variable(Variable::Assign { name: Expr::Name(given), .. }) if given == name)
    }
    // How often some statements read a name: by the name, or by a function that reads it.
    fn reads(body: &[Statement], name: &str, readers: &[String]) -> usize {
        let body = outside(body);
        let mut given = 0;
        each(&body, &mut |statement| given += usize::from(gives(statement, name)));
        let called: usize = readers.iter().map(|reader| names(&body, reader)).sum();
        names(&body, name) - given + called
    }
    // gives the name its value where it is declared, when the one statement that gives it is in this body or below
    fn settle(body: &mut [Statement], name: &str, all: usize, readers: &[String]) -> bool {
        if let Some(at) = body.iter().position(|statement| gives(statement, name)) {
            if reads(&body[at..=at], name, readers) != 0 || reads(&body[at + 1..], name, readers) != all {
                return false;
            }
            if let Statement::Variable(Variable::Assign { value, .. }) = &body[at] {
                // a call whose result nothing reads is made for what it does
                body[at] = match (all, value) {
                    (0, Expr::Call { .. }) => Statement::Evaluate(value.clone()),
                    _ => Statement::Variable(Variable::constant(name, value.clone())),
                };
            }
            return true;
        }
        body.iter_mut().any(|statement| match statement {
            Statement::If {
                then_body, else_body, ..
            } => settle(then_body, name, all, readers) || settle(else_body, name, all, readers),
            Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                settle(body, name, all, readers)
            }
            _ => false,
        })
    }
    fn dropped(body: &mut Vec<Statement>, name: &str) {
        body.retain(|statement| {
            !matches!(statement, Statement::Variable(Variable::Declare { name: declared, value: Expr::Null, mutable: true, .. }) if declared == name)
        });
        for statement in body {
            match statement {
                Statement::If {
                    then_body, else_body, ..
                } => {
                    dropped(then_body, name);
                    dropped(else_body, name);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    dropped(body, name)
                }
                _ => {}
            }
        }
    }
    let mut empty: Vec<String> = Vec::new();
    let mut functions: Vec<&code::Function> = Vec::new();
    each(body, &mut |statement| match statement {
        Statement::Variable(Variable::Declare {
            name,
            value: Expr::Null,
            mutable: true,
            ..
        }) => empty.push(name.clone()),
        Statement::Function(function) => functions.push(function),
        _ => {}
    });
    let functions: Vec<(String, Vec<Statement>)> = (functions.into_iter())
        .map(|function| (function.name.clone(), function.body.clone()))
        .collect();
    for name in empty {
        // the functions that read the name, themselves or through one they call
        let mut readers: Vec<String> = Vec::new();
        loop {
            let more: Vec<String> = (functions.iter())
                .filter(|(function, body)| {
                    !readers.contains(function)
                        && (names(body, &name) > 0 || readers.iter().any(|reader| names(body, reader) > 0))
                })
                .map(|(function, _)| function.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            readers.extend(more);
        }
        let mut given = 0;
        each(body, &mut |statement| given += usize::from(gives(statement, &name)));
        let all = reads(body, &name, &readers);
        if given == 1 && settle(body, &name, all, &readers) {
            dropped(body, &name);
        }
    }
}

// What values written alike each write for themselves, when it is one list or object: a sentence
// among sentences realized the same way. A list of one is the one.
fn differing(values: &[Expr]) -> Option<Vec<Expr>> {
    let lifted: Vec<(Expr, Vec<Expr>)> = (values.iter())
        .map(|value| {
            let mut value = value.clone();
            let mut constants = Vec::new();
            code::rewrite_expr(&mut value, &mut lift(&mut constants, &[]));
            (value, constants)
        })
        .collect();
    let (shape, first) = lifted.first()?;
    if lifted.iter().any(|(other, _)| other != shape) {
        return None;
    }
    let mut places = (0..first.len()).filter(|place| lifted.iter().any(|(_, constants)| constants[*place] != first[*place]));
    let (Some(place), None) = (places.next(), places.next()) else {
        return None;
    };
    let mut parts: Vec<Expr> = lifted.iter().map(|(_, constants)| constants[place].clone()).collect();
    while parts
        .iter()
        .all(|part| matches!(part, Expr::Array(items) if items.len() == 1))
    {
        parts = (parts.into_iter())
            .filter_map(|part| match part {
                Expr::Array(mut items) => items.pop(),
                _ => None,
            })
            .collect();
    }
    (parts.iter())
        .all(|part| matches!(part, Expr::Array(_) | Expr::Object(_)))
        .then_some(parts)
}

// The name of the function that holds what an agent does. The other entries call it.
fn details_name(lang: ScorerLang) -> &'static str {
    match lang {
        ScorerLang::Python => "run_details",
        ScorerLang::Typescript => "runDetails",
    }
}

pub(super) const ALPHANUMERIC: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

// The functions of an agent around what its entry function does. `told` is whether the agent
// reads which trace of a run it is.
fn assemble(
    model: &Model,
    lang: ScorerLang,
    told: bool,
    build: &dyn Fn(bool) -> Result<Body, String>,
) -> Result<Agent, String> {
    {
        let Body {
            name: trace_name,
            statements: mut body,
            numbered,
            twins,
            constants,
            mocked,
        } = build(told)?;
        let references = code::references(&body);
        let mut helpers: Vec<crate::mocking::Helper> = Vec::new();
        for helper in model.functions.iter().filter_map(|function| function.helper(lang)) {
            // one helper may serve several functions, and each says what its own call returns
            let called = references.contains(&Dependency::Variable(helper.name.into()));
            let known = |known: &crate::mocking::Helper| known.name == helper.name && known.operation == helper.operation;
            if called && !helpers.iter().any(known) {
                helpers.push(*helper);
            }
        }
        // a helper that needs the run's seed gets it from the random source, and the agent takes one
        let seeded = helpers.iter().any(|helper| helper.seeded);
        // such an agent can be any trace of the run, so it is printed again reading which one it is
        if seeded && !told {
            return assemble(model, lang, true, build);
        }
        let seed: Vec<code::Parameter> = match (seeded, lang) {
            (false, _) => vec![],
            (true, ScorerLang::Python) => vec![
                code::Parameter::new("seed").with_default(Expr::Null).keyword(),
                code::Parameter::new("trace").with_default(Expr::number(0)).keyword(),
            ],
            (true, ScorerLang::Typescript) => vec![
                code::Parameter::new("seed")
                    // a seed past what a number holds exactly is given as a bigint
                    .typed("number | bigint | undefined")
                    .with_default(Expr::from("undefined")),
                code::Parameter::new("trace").typed("number").with_default(Expr::number(0)),
            ],
        };
        let details_name = details_name(lang);
        let logger = match lang {
            ScorerLang::Python => code::Parameter::new("logger").with_default(Expr::Null).keyword(),
            ScorerLang::Typescript => code::Parameter::new("logger").typed("any").with_default(Expr::Null),
        };
        let mut parameters = match lang {
            ScorerLang::Python => vec![
                code::Parameter::new("input").with_default("_MISSING"),
                code::Parameter::new("random_source")
                    .with_default(Expr::from("random").member("random"))
                    .keyword(),
            ],
            ScorerLang::Typescript => vec![
                code::Parameter::new("input").typed("unknown").with_default("_MISSING"),
                code::Parameter::new("randomSource")
                    .typed("() => number")
                    .with_default(Expr::from("Math").member("random")),
            ],
        };
        parameters.extend(seed);
        // An agent that reads the time takes when its run begins, so a caller can run it at any moment.
        let mut clocked = mocked.iter().any(|system| system.timed);
        code::rewrite(&mut body, &mut |value| {
            clocked |= matches!(value, Expr::Member(target, read) if read == "now" && matches!(&**target, Expr::Name(name) if name == "context"));
        });
        if clocked {
            parameters.push(match lang {
                ScorerLang::Python => code::Parameter::new("now").with_default(Expr::Null).keyword(),
                ScorerLang::Typescript => code::Parameter::new("now")
                    .typed("Date | string | number | null")
                    .with_default(Expr::Null),
            });
        }
        // the logger comes last, so a caller that gives none writes what it always wrote
        let mut details = code::Function::new(details_name, parameters.iter().cloned().chain([logger]).collect());
        details.exported = true;
        details.declare("root", scope_expr(&trace_name, "task", Expr::Null))?;
        details.body.append(&mut body);
        let invoke = |traced: bool| {
            let random = Expr::Name(random_name(lang).into());
            if lang == ScorerLang::Python {
                let mut keywords = vec![("random_source".into(), random)];
                if seeded {
                    keywords.push(("seed".into(), "seed".into()));
                    keywords.push(("trace".into(), "trace".into()));
                }
                if clocked {
                    keywords.push(("now".into(), "now".into()));
                }
                if traced {
                    keywords.push(("logger".into(), "logger".into()));
                }
                Expr::Call {
                    function: Box::new(details_name.into()),
                    args: vec!["input".into()],
                    keywords,
                }
            } else {
                let mut args = vec!["input".into(), random];
                if seeded {
                    args.push("seed".into());
                    args.push("trace".into());
                }
                if clocked {
                    args.push("now".into());
                }
                if traced {
                    args.push("logger".into());
                }
                Expr::call(details_name, args)
            }
        };
        let mut run = code::Function::new("run", parameters.clone());
        run.exported = true;
        run.body
            .push(code::Statement::Return(invoke(false).index(Expr::string("output"))));
        let logger = if lang == ScorerLang::Python {
            code::Parameter::new("logger")
        } else {
            code::Parameter::new("logger").typed("any")
        };
        let mut traced = code::Function::new(
            if lang == ScorerLang::Python {
                "run_traced"
            } else {
                "runTraced"
            },
            std::iter::once(logger).chain(parameters).collect(),
        );
        traced.exported = true;
        traced
            .body
            .push(code::Statement::Return(invoke(true).index(Expr::string("output"))));
        if lang == ScorerLang::Typescript {
            run.returns = Some("unknown".into());
            traced.returns = Some("unknown".into());
        }
        let mut functions = vec![details, run, traced];
        let mut contracts = if matches!(functions[0].body.get(1), Some(Statement::TraceScope { .. })) {
            typing::functions(&mut functions, lang, &numbered, &helpers)
        } else {
            vec![]
        };
        let handed = share(&mut functions, &twins, &constants, lang);
        let held = model.added::<crate::mocking::Systems>();
        // use the noun if it's free
        let nouns: std::collections::HashMap<_, _> = mocked
            .iter()
            .flat_map(|system| &system.tools)
            .filter_map(|(span, _, _)| {
                let (verb, noun) = span.split_once('_')?;
                if !matches!(verb, "find" | "fetch" | "record" | "read")
                    || !noun.starts_with(|c: char| c.is_ascii_lowercase())
                    || !span.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit())
                {
                    return None;
                }
                Some((cased(span, lang), cased(noun, lang)))
            })
            .collect();
        let systems = outside(
            &mut functions,
            mocked,
            held.map_or(&[][..], |systems| &systems.0),
            &mut contracts,
            lang,
        )?;
        let constants: Vec<(String, Expr)> = (constants.into_iter()).filter(|(name, _)| handed.contains(name)).collect();
        if seeded {
            let seeded = |source: Expr| Expr::call("seeded", vec![source, "seed".into(), "trace".into()]);
            let mut given = false;
            let execute = (functions.iter_mut())
                .find(|function| function.name == details_name)
                .ok_or("the agent has no entry function")?;
            for statement in &mut execute.body {
                if let Statement::Variable(Variable::Declare {
                    value: Expr::New { class, args },
                    ..
                }) = statement
                    && class == "ExecutionContext"
                    && let Some(source) = args.get_mut(1)
                {
                    *source = seeded(source.clone());
                    given = true;
                }
            }
            // without a context the steps read the random source by name
            if !given {
                let source = Expr::Name(random_name(lang).into());
                execute.body.insert(
                    0,
                    Statement::Variable(Variable::Assign {
                        name: source.clone(),
                        value: seeded(source),
                    }),
                );
            }
        }
        if clocked {
            let execute = (functions.iter_mut())
                .find(|function| function.name == details_name)
                .ok_or("the agent has no entry function")?;
            code::rewrite(&mut execute.body, &mut |value| {
                if let Expr::New { class, args } = value
                    && class == "ExecutionContext"
                {
                    args.push("now".into());
                }
            });
        }
        for function in &mut functions {
            let mut used = HashSet::new();
            code::rewrite(&mut function.body, &mut |expr| {
                if let Expr::Name(name) = expr {
                    used.insert(name.clone());
                }
            });
            simplify_steps(&mut function.body, &used);
        }
        for function in &mut functions {
            renamed_once(function);
            one_word(function, lang, &nouns);
        }
        drawn(&mut functions, lang);
        text_predicates(&mut functions, lang);
        Ok(Agent {
            helpers,
            functions,
            constants,
            contracts,
            systems,
        })
    }
}

// What a step hands back is its result. A value called an output keeps that name only where the
// function also holds the result it is a part of, so that one word is not said two ways.
fn one_word(function: &mut code::Function, lang: ScorerLang, nouns: &std::collections::HashMap<String, String>) {
    let (output, result) = match lang {
        ScorerLang::Python => ("_output", "_result"),
        ScorerLang::Typescript => ("Output", "Result"),
    };
    fn named(function: &mut code::Function, from: &str, to: &str) {
        fn body(statements: &mut [Statement], from: &str, to: &str) {
            for statement in statements.iter_mut() {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) if name == from => *name = to.to_owned(),
                    Statement::ForRange { index, body: inner, .. } => {
                        if index == from {
                            *index = to.to_owned();
                        }
                        body(inner, from, to);
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        body(then_body, from, to);
                        body(else_body, from, to);
                    }
                    Statement::Repeat { body: inner, .. } | Statement::TraceScope { body: inner, .. } => body(inner, from, to),
                    Statement::Function(inner) => named(inner, from, to),
                    _ => {}
                }
            }
        }
        for parameter in &mut function.parameters {
            if parameter.name == from {
                parameter.name = to.to_owned();
            }
        }
        body(&mut function.body, from, to);
    }
    let mut names: Vec<String> = function.parameters.iter().map(|parameter| parameter.name.clone()).collect();
    names.extend(code::declared(&function.body));
    names.sort_unstable();
    names.dedup();
    let mut occupied = reserved();
    occupied.extend(names.iter().cloned());
    occupied.insert(function.name.clone());
    code::rewrite(&mut function.body, &mut |expr| {
        if let Expr::Name(name) = expr {
            occupied.insert(name.clone());
        }
    });
    for name in &names {
        let Some(stem) = name
            .strip_suffix(output)
            .or_else(|| name.strip_suffix(result))
            .filter(|stem| !stem.is_empty())
        else {
            continue;
        };
        let to = nouns
            .get(stem)
            .filter(|noun| !occupied.contains(*noun))
            .cloned()
            .unwrap_or_else(|| format!("{stem}{result}"));
        if !occupied.insert(to.clone()) {
            continue;
        }
        named(function, name, &to);
        code::rewrite(&mut function.body, &mut |value| match value {
            Expr::Name(found) if found == name => *found = to.clone(),
            Expr::Read { dependency, .. } => {
                let (Dependency::Variable(found) | Dependency::Field(found, _) | Dependency::Child(found, _)) = dependency;
                if found == name {
                    *found = to.clone();
                }
            }
            _ => {}
        });
    }
}

// keep the missing row check ahead of the field tests
fn text_predicates(functions: &mut Vec<code::Function>, lang: ScorerLang) {
    fn tested(value: &Expr) -> Option<(&Expr, usize)> {
        let text = match value {
            Expr::Binary {
                op: BinOp::And | BinOp::Or,
                left,
                right,
            } => {
                let (a, n) = tested(left)?;
                let (b, m) = tested(right)?;
                return (a == b).then_some((a, n + m));
            }
            Expr::Unary { op: UnaryOp::Not, value } => return tested(value),
            Expr::Contains(part, text) if matches!(**part, Expr::String(_)) => text,
            Expr::Binary {
                op: BinOp::Eq | BinOp::Ne,
                left,
                right,
            } if matches!(**right, Expr::String(_)) => left,
            Expr::Call { function, args, .. } if matches!(args.as_slice(), [Expr::String(_)]) => {
                let Expr::Member(text, method) = &**function else {
                    return None;
                };
                if !matches!(method.as_str(), "startswith" | "endswith" | "startsWith" | "endsWith") {
                    return None;
                }
                text
            }
            _ => return None,
        };
        Some((text, 1))
    }
    let Some(position) = functions.iter().position(|f| f.name == details_name(lang)) else {
        return;
    };
    let mut used: HashSet<_> = functions.iter().map(|f| f.name.clone()).collect();
    let entry = &mut functions[position];
    used.extend(code::declared(&entry.body));
    used.extend(entry.parameters.iter().map(|p| p.name.clone()));
    let mut predicates = Vec::new();
    code::rewrite(&mut entry.body, &mut |value| {
        let Expr::Conditional { condition, .. } = value else { return };
        let mut group = condition.as_mut();
        while tested(group).is_none() {
            let Expr::Binary {
                op: BinOp::And | BinOp::Or,
                right,
                ..
            } = group
            else {
                return;
            };
            group = right;
        }
        let Some((text, 3..)) = tested(group) else { return };
        let Expr::Call { function, args, .. } = text else { return };
        let Expr::Member(trim, method) = &**function else { return };
        if !args.is_empty() || !matches!(method.as_str(), "lower" | "upper" | "toLowerCase" | "toUpperCase") {
            return;
        }
        let Some((Op::Trim, [field])) = trim.operation() else { return };
        let Some((Op::Index, [Expr::Name(_), Expr::String(key)])) = field.operation() else {
            return;
        };
        let name = allocate(&format!("matches_{key}"), "", lang, &mut used);
        let python = lang == ScorerLang::Python;
        let parameter = code::Parameter::new("text").typed(if python { "str" } else { "string" });
        let mut predicate = code::Function::new(name.clone(), vec![parameter]);
        predicate.returns = Some(if python { "bool" } else { "boolean" }.into());
        let mut result = group.clone();
        code::rewrite_expr(&mut result, &mut |v| {
            if v == text {
                *v = Expr::from("text")
            }
        });
        predicate.body.push(Statement::Return(result));
        predicates.push(predicate);
        *group = Expr::call(name, vec![text.clone()]);
    });
    functions.splice(position..position, predicates);
}

// keep checks that can draw or fail, even on an empty join
fn simplify_steps(body: &mut Vec<Statement>, used: &HashSet<String>) {
    fn flag(value: &Expr) -> bool {
        match value {
            Expr::Name(_) | Expr::Bool(_) => true,
            Expr::Binary {
                op: BinOp::And | BinOp::Or,
                left,
                right,
            } => flag(left) && flag(right),
            _ => false,
        }
    }
    body.retain_mut(|step| {
        match step {
            // tracing might be the only reader
            Statement::Variable(Variable::Declare {
                name,
                value,
                mutable: false,
                ..
            }) if !used.contains(name)
                && matches!(&*value, Expr::Call {function, ..} if matches!(&**function, Expr::Name(_))) =>
            {
                *step = Statement::Evaluate(value.clone());
            }
            Statement::If {
                condition,
                then_body,
                else_body,
            } => {
                simplify_steps(then_body, used);
                simplify_steps(else_body, used);
                if then_body.is_empty() && else_body.is_empty() && flag(condition) {
                    return false;
                }
            }
            Statement::TraceScope { body, .. } | Statement::Repeat { body, .. } | Statement::ForRange { body, .. } => {
                simplify_steps(body, used)
            }
            Statement::Function(function) => simplify_steps(&mut function.body, used),
            _ => {}
        }
        true
    });
}

// A value that is only ever handed straight on under another name is given that name where it is made.
fn renamed_once(function: &mut code::Function) {
    fn target(statement: &Statement) -> Option<&str> {
        match statement {
            Statement::Variable(Variable::Declare { name, .. }) => Some(name),
            Statement::Variable(Variable::Assign {
                name: Expr::Name(name), ..
            }) => Some(name),
            _ => None,
        }
    }
    fn value(statement: &Statement) -> Option<&Expr> {
        match statement {
            Statement::Variable(Variable::Declare { value, .. } | Variable::Assign { value, .. }) => Some(value),
            _ => None,
        }
    }
    // how often a name is written and how often each write is followed by handing it on
    fn count(body: &[Statement], name: &str, written: &mut usize, handed: &mut usize) {
        for (index, statement) in body.iter().enumerate() {
            if target(statement) == Some(name) {
                *written += 1;
                let next = body.get(index + 1);
                let call = matches!(value(statement), Some(Expr::Call { .. }));
                if call
                    && next.and_then(target).is_some_and(|other| other != name)
                    && matches!(next.and_then(value), Some(Expr::Name(read)) if read == name)
                {
                    *handed += 1;
                }
            }
            match statement {
                Statement::If {
                    then_body, else_body, ..
                } => {
                    count(then_body, name, written, handed);
                    count(else_body, name, written, handed);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    count(body, name, written, handed)
                }
                _ => {}
            }
        }
    }
    let mut names: Vec<String> = code::declared(&function.body);
    names.sort_unstable();
    names.dedup();
    for name in names {
        let (mut written, mut handed) = (0, 0);
        count(&function.body, &name, &mut written, &mut handed);
        let read = {
            let mut read = 0;
            let mut body = function.body.clone();
            code::rewrite(&mut body, &mut |value| {
                if matches!(value, Expr::Name(found) if *found == name) {
                    read += 1;
                }
            });
            read
        };
        // a write through a name target is counted as a read by the walk, once for each
        let assigned = {
            fn assigns(body: &[Statement], name: &str) -> usize {
                body.iter()
                    .map(|statement| match statement {
                        Statement::Variable(Variable::Assign {
                            name: Expr::Name(found), ..
                        }) => usize::from(found == name),
                        Statement::If {
                            then_body, else_body, ..
                        } => assigns(then_body, name) + assigns(else_body, name),
                        Statement::Repeat { body, .. }
                        | Statement::ForRange { body, .. }
                        | Statement::TraceScope { body, .. } => assigns(body, name),
                        _ => 0,
                    })
                    .sum()
            }
            assigns(&function.body, &name)
        };
        if written == 0 || written != handed || read - assigned != handed {
            continue;
        }
        fn hand(body: &mut Vec<Statement>, name: &str) {
            let mut index = 0;
            while index < body.len() {
                if target(&body[index]) == Some(name) {
                    let made = match body.remove(index) {
                        Statement::Variable(Variable::Declare { value, annotation, .. }) => (value, annotation),
                        Statement::Variable(Variable::Assign { value, .. }) => (value, None),
                        _ => unreachable!("the statement gives the name a value"),
                    };
                    match &mut body[index] {
                        Statement::Variable(Variable::Declare { value, annotation, .. }) => {
                            *value = made.0;
                            if annotation.is_none() {
                                *annotation = made.1;
                            }
                        }
                        Statement::Variable(Variable::Assign { value, .. }) => *value = made.0,
                        _ => unreachable!("the next statement hands the value on"),
                    }
                }
                match &mut body[index] {
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        hand(then_body, name);
                        hand(else_body, name);
                    }
                    Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                        hand(body, name)
                    }
                    _ => {}
                }
                index += 1;
            }
        }
        hand(&mut function.body, &name);
    }
}

// A value the entry function works out at length from little is a function of its own, named for the
// value, so the entry function reads as the steps it takes. It is given the context when it draws and
// the values it reads, each of which is declared with its type.
fn drawn(functions: &mut Vec<code::Function>, lang: ScorerLang) {
    const LONG: usize = 16;
    let Some(position) = functions.iter().position(|function| function.name == details_name(lang)) else {
        return;
    };
    let mut entry = functions[position].clone();
    let mut locals: HashSet<String> = entry.parameters.iter().map(|parameter| parameter.name.clone()).collect();
    locals.extend(code::declared(&entry.body));
    let mut taken: HashSet<String> = functions.iter().map(|function| function.name.clone()).collect();
    taken.extend(locals.iter().cloned());
    // the values whose type is written where they are declared, and only once
    use std::collections::HashMap;
    fn typed(body: &[Statement], text: &str, found: &mut HashMap<String, Option<String>>) {
        // text put together from a written part is text, whatever it is joined with
        fn written(value: &Expr) -> bool {
            match value {
                Expr::String(_) | Expr::Template(_) => true,
                Expr::Binary {
                    left,
                    op: BinOp::Add,
                    right,
                } => written(left) || written(right),
                _ => false,
            }
        }
        for statement in body {
            match statement {
                Statement::Variable(Variable::Declare {
                    name, annotation, value, ..
                }) => {
                    let annotation = annotation.clone().or_else(|| written(value).then(|| text.to_owned()));
                    let known = found.entry(name.clone()).or_insert_with(|| annotation.clone());
                    if *known != annotation {
                        *known = None;
                    }
                }
                Statement::If {
                    then_body, else_body, ..
                } => {
                    typed(then_body, text, found);
                    typed(else_body, text, found);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    typed(body, text, found)
                }
                _ => {}
            }
        }
    }
    let mut types = HashMap::new();
    typed(
        &entry.body,
        if lang == ScorerLang::Python { "str" } else { "string" },
        &mut types,
    );
    types.insert("context".into(), Some("ExecutionContext".into()));
    struct Made<'a> {
        lang: ScorerLang,
        locals: &'a HashSet<String>,
        types: &'a HashMap<String, Option<String>>,
        taken: &'a mut HashSet<String>,
        functions: Vec<code::Function>,
    }
    fn walk(body: &mut [Statement], made: &mut Made) {
        for statement in body {
            match statement {
                Statement::Variable(Variable::Declare {
                    name, value, annotation, ..
                }) if value.size() >= LONG => {
                    let mut read: Vec<String> = (value.references().into_iter())
                        .map(|read| match read {
                            Dependency::Variable(name) | Dependency::Field(name, _) | Dependency::Child(name, _) => name,
                        })
                        .filter(|read| made.locals.contains(read))
                        .collect();
                    read.sort_unstable_by_key(|read| (read != "context", read.clone()));
                    read.dedup();
                    let known = read.iter().all(|read| made.types.get(read).is_some_and(Option::is_some));
                    if read.is_empty() || !known || read.contains(name) {
                        continue;
                    }
                    let verb = if read[0] == "context" { "draw" } else { "build" };
                    let base = match made.lang {
                        ScorerLang::Python => format!("{verb}_{name}"),
                        ScorerLang::Typescript => format!("{verb}{}{}", name[..1].to_ascii_uppercase(), &name[1..]),
                    };
                    let parameters: Vec<code::Parameter> = (read.iter())
                        .map(|read| code::Parameter::new(read.clone()).typed(made.types[read].clone().unwrap_or_default()))
                        .collect();
                    let body = vec![Statement::Return(value.clone())];
                    // the same value worked out the same way in two places is one function
                    let same = (made.functions.iter())
                        .find(|known| known.name.starts_with(&base) && known.parameters == parameters && known.body == body)
                        .map(|known| known.name.clone());
                    let called = same.unwrap_or_else(|| {
                        let mut called = base.clone();
                        let mut number = 2;
                        while made.taken.contains(&called) {
                            called = format!("{base}{}{number}", if made.lang == ScorerLang::Python { "_" } else { "" });
                            number += 1;
                        }
                        made.taken.insert(called.clone());
                        let mut function = code::Function::new(called.clone(), parameters);
                        function.returns = annotation.clone();
                        function.body = body;
                        made.functions.push(function);
                        called
                    });
                    *value = Expr::call(called.as_str(), read.iter().map(|read| Expr::from(read.as_str())).collect());
                    *annotation = None;
                }
                Statement::If {
                    then_body, else_body, ..
                } => {
                    walk(then_body, made);
                    walk(else_body, made);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    walk(body, made)
                }
                _ => {}
            }
        }
    }
    let mut made = Made {
        lang,
        locals: &locals,
        types: &types,
        taken: &mut taken,
        functions: Vec::new(),
    };
    walk(&mut entry.body, &mut made);
    let made = made.functions;
    functions[position] = entry;
    functions.splice(position..position, made);
}

/// What stands in a step for the call of the system that answers it, until the system's module is named.
pub(super) const SERVED_CALL: &str = "served by system";

/// A system an agent's tools call, as the planner writes it: a function for each tool and each graph
/// of timers, and the tables those read besides what the system holds.
#[derive(Clone, Debug)]
pub(super) struct Mocked {
    pub vertex: bts_lang::VertexId,
    // the name the system states
    pub system: String,
    // each tool by the name of its span
    pub tools: Vec<(String, code::Function, Option<String>)>,
    pub members: Vec<code::Function>,
    pub tables: Vec<(String, Expr)>,
    // whether a graph of timers reads the system's clock
    pub timed: bool,
    // the fields a call gives a whole new value, and the fields a call changes inside
    pub replaced: Vec<String>,
    pub changed: Vec<String>,
}

/// The file a system's module is written to and the name an agent reads it by.
pub(super) fn system_names(system: &str, lang: ScorerLang) -> Result<(String, String), String> {
    let module = super::planning::module_stem(system)?;
    let name = match lang {
        ScorerLang::Python => module.clone(),
        ScorerLang::Typescript => cased(&module, lang),
    };
    Ok((module, name))
}

// a name as a function of the language is written
pub(super) fn cased(name: &str, lang: ScorerLang) -> String {
    match lang {
        ScorerLang::Python => name.to_owned(),
        ScorerLang::Typescript => {
            let mut parts = name.split('_').filter(|part| !part.is_empty());
            let first = parts.next().unwrap_or_default().to_string();
            parts.fold(first, |name, part| name + &part[..1].to_ascii_uppercase() + &part[1..])
        }
    }
}

// name the lookup at first use, after any early exits
fn name_record_reads(body: &mut Vec<Statement>, tables: &[String], lang: ScorerLang) {
    fn indexed(value: &Expr) -> Option<(&Expr, &Expr)> {
        match value {
            Expr::Index(base, key) => Some((base, key)),
            _ => match value.operation()? {
                (Op::Index, [base, key]) => Some((base, key)),
                _ => None,
            },
        }
    }
    fn replaces(body: &[Statement], read: &Expr) -> bool {
        body.iter().any(|step| match step {
            Statement::Variable(Variable::Assign { name, .. }) => name == read,
            Statement::If {
                then_body, else_body, ..
            } => replaces(then_body, read) || replaces(else_body, read),
            _ => false,
        })
    }
    let mut used = reserved();
    used.extend(["request", "result", "self"].map(str::to_owned));
    let mut at = 0;
    while at < body.len() {
        let first = match &body[at] {
            Statement::If { condition, .. } => condition,
            Statement::Variable(Variable::Declare { value, .. }) => value,
            _ => {
                at += 1;
                continue;
            }
        };
        let mut eager = true;
        let mut candidates = Vec::new();
        code::rewrite_expr(&mut first.clone(), &mut |expr| {
            if matches!(
                expr,
                Expr::Conditional { .. }
                    | Expr::Lambda { .. }
                    | Expr::Map { .. }
                    | Expr::Binary {
                        op: BinOp::And | BinOp::Or,
                        ..
                    }
            ) {
                eager = false;
            }
            if let Some((Expr::Name(table), key)) = indexed(expr)
                && tables.contains(table)
                && let Some((Expr::Name(base), Expr::String(_))) = indexed(key)
                && base == "request"
                && !candidates.iter().any(|(_, read)| read == expr)
            {
                candidates.push((table.to_lowercase(), expr.clone()));
            }
        });
        if eager {
            for (table, read) in candidates {
                let mut count = 0;
                code::rewrite(&mut body[at..], &mut |value| count += usize::from(*value == read));
                if count < 2 || replaces(&body[at..], &read) {
                    continue;
                }
                let stem = table.strip_suffix('s').unwrap_or(&table);
                let local = allocate(stem, "record", lang, &mut used);
                code::rewrite(&mut body[at..], &mut |value| {
                    if *value == read {
                        *value = Expr::Name(local.clone())
                    }
                });
                body.insert(at, Statement::Variable(Variable::constant(local, read)));
                at += 1;
            }
        }
        at += 1;
    }
}

// let the span log plain replies
fn trace_invocation(body: &mut Vec<Statement>, call: &Expr, lang: ScorerLang, forwards: bool) {
    fn logged(step: &Statement) -> Option<(&str, &Expr)> {
        let Statement::Evaluate(Expr::Call {
            function,
            args,
            keywords,
        }) = step
        else {
            return None;
        };
        if **function != Expr::from("span").member("log") {
            return None;
        }
        let fields = match args.as_slice() {
            [] => keywords,
            [Expr::Object(fields)] if keywords.is_empty() => fields,
            _ => return None,
        };
        let [(key, value)] = fields.as_slice() else { return None };
        Some((key, value))
    }
    let Some(index) = body
        .iter()
        .position(|step| matches!(logged(step), Some(("input", Expr::Name(n))) if n == "request"))
    else {
        return;
    };
    // only fold the usual log calls so custom steps stay in order
    if let [
        _,
        Statement::Variable(Variable::Declare { name, value, .. }),
        Statement::Variable(Variable::Declare {
            name: result,
            value: output,
            ..
        }),
        log,
        rest @ ..,
    ] = &body[index..]
        && name == "served"
        && value == call
        && result == "result"
        && matches!(logged(log), Some(("output", Expr::Name(n))) if n == result)
    {
        let read = |key| Expr::op(Op::Index, vec![Expr::from("served"), Expr::string(key)]);
        if *output != Expr::op(Op::Value, vec![read("output")]) {
            return;
        }
        let method = if lang == ScorerLang::Python {
            "invoke_result"
        } else {
            "invokeResult"
        };
        let invoke = Expr::call(
            Expr::from("span").member(method),
            vec!["request".into(), call.clone().lambda(vec![])],
        );
        match rest {
            [error, tail @ ..]
                if matches!(logged(error), Some(("error", v)) if *v == read("error"))
                    && !code::references(tail).contains(&Dependency::Variable("served".into())) =>
            {
                let result = invoke.index(Expr::string("result"));
                body.splice(index..index + 5, [Statement::Variable(Variable::constant("result", result))]);
            }
            [
                Statement::Variable(Variable::Declare { name, value, .. }),
                error,
                Statement::Return(Expr::Object(fields)),
            ] if *value == Expr::op(Op::Value, vec![read("error")])
                && matches!(logged(error), Some(("error", Expr::Name(n))) if n == name)
                && *fields
                    == vec![
                        ("error".to_owned(), Expr::Name(name.clone())),
                        ("result".to_owned(), Expr::from("result")),
                    ] =>
            {
                body.truncate(index);
                body.push(Statement::Return(invoke));
            }
            _ => {}
        }
        return;
    }
    // the caller still picks the route
    if !forwards {
        return;
    }
    let [
        _,
        Statement::Variable(Variable::Declare { name, value, .. }),
        output,
        extra @ ..,
        Statement::Return(_),
    ] = &body[index..]
    else {
        return;
    };
    if name != "result"
        || !matches!(value.operation(), Some((Op::Value, [v])) if v == call)
        || !matches!(logged(output), Some(("output", Expr::Name(n))) if n == "result")
    {
        return;
    }
    let mut keywords = Vec::new();
    for (i, log) in extra.iter().enumerate() {
        match logged(log) {
            Some(("metadata", obj @ Expr::Object(fields)))
                if keywords.is_empty()
                    && fields
                        .iter()
                        .all(|(_, v)| matches!(v, Expr::Name(_) | Expr::String(_) | Expr::Number(_) | Expr::Bool(_))) =>
            {
                keywords.push(("metadata".into(), obj.clone()))
            }
            Some(("duration", duration)) if i + 1 == extra.len() => {
                let Some((Op::Duration, [v @ Expr::Name(_)])) = duration.operation() else {
                    return;
                };
                keywords.push(("duration".into(), v.clone()));
            }
            _ => return,
        }
    }
    body.truncate(index);
    body.push(Statement::Return(Expr::Call {
        function: Box::new(Expr::from("span").member("invoke")),
        args: vec!["request".into(), call.clone().lambda(vec![])],
        keywords,
    }));
}

// A system the agent's tools call is a module of its own. It holds what the system knows, which a
// call may change, and one function for each tool. The step that is the tool hands the system its
// request and the run, and reads what comes back.
fn outside(
    functions: &mut [code::Function],
    mocked: Vec<Mocked>,
    systems: &[crate::mocking::System],
    contracts: &mut Vec<(String, Json)>,
    lang: ScorerLang,
) -> Result<Vec<Outside>, String> {
    fn written(value: &Json) -> Expr {
        match value {
            Json::Null => Expr::Null,
            Json::Bool(flag) => Expr::Bool(*flag),
            Json::Number(number) => Expr::Number(number.to_string()),
            Json::String(text) => Expr::string(text),
            Json::Array(items) => Expr::Array(items.iter().map(written).collect()),
            Json::Object(fields) => Expr::Object(fields.iter().map(|(key, value)| (key.clone(), written(value))).collect()),
        }
    }
    let mut plain_lookups = HashSet::new();
    let first_reply = contracts.len();
    let mut modules = Vec::new();
    for system in mocked {
        let (module, name) = system_names(&system.system, lang)?;
        let mut known = Outside {
            module,
            name: name.clone(),
            ..Outside::default()
        };
        // what the system holds when a run starts, then what its graphs stand on
        let held = systems.iter().find(|known| known.name == system.system);
        let mut replaced = Vec::new();
        for (field, value) in held.into_iter().flat_map(|held| &held.held) {
            if system.replaced.contains(field) {
                replaced.push((field.clone(), written(value)));
                continue;
            }
            let name = field.to_ascii_uppercase();
            if system.changed.contains(field) {
                known.open.push(name.clone());
            }
            known.constants.push((name, written(value)));
        }
        // what a call replaces whole is kept in one table, so a call can put a new value in its place
        if !replaced.is_empty() {
            known.open.push("HELD".into());
            known.constants.push(("HELD".into(), Expr::Object(replaced)));
        }
        known.constants.extend(system.tables);
        if system.timed {
            known.constants.push((
                "CLOCK".into(),
                Expr::New {
                    class: "Clock".into(),
                    args: Vec::new(),
                },
            ));
        }
        let tables: Vec<String> = known.constants.iter().map(|(name, _)| name.clone()).collect();
        // direct reads need the field on every record
        fn common_fields<'a>(records: impl Iterator<Item = &'a Expr>) -> HashSet<String> {
            records
                .map(|row| match row {
                    Expr::Object(fields) => fields.iter().map(|(key, _)| key.clone()).collect::<HashSet<_>>(),
                    _ => HashSet::new(),
                })
                .reduce(|mut fields, keys| {
                    fields.retain(|key| keys.contains(key));
                    fields
                })
                .unwrap_or_default()
        }
        fn replaces_row(body: &[Statement], table: &str) -> bool {
            body.iter().any(|step| match step {
                Statement::Variable(Variable::Assign {
                    name: Expr::Index(base, _),
                    ..
                }) => matches!(&**base, Expr::Name(name) if name == table),
                Statement::If {
                    then_body, else_body, ..
                } => replaces_row(then_body, table) || replaces_row(else_body, table),
                _ => false,
            })
        }
        let mut row_fields = std::collections::HashMap::new();
        for (table, value) in &known.constants {
            if let Expr::Object(rows) = value
                && !system.tools.iter().any(|(_, tool, _)| replaces_row(&tool.body, table))
            {
                row_fields.insert(table, common_fields(rows.iter().map(|(_, row)| row)));
            }
        }
        let mut member_fields = std::collections::HashMap::new();
        for member in &system.members {
            let records = member.body.iter().filter_map(|step| match step {
                Statement::Return(value) => Some(value),
                Statement::If { then_body, .. } => match then_body.first() {
                    Some(Statement::Return(value)) => Some(value),
                    _ => None,
                },
                _ => None,
            });
            member_fields.insert(cased(&member.name, lang), common_fields(records));
        }
        // a table read by a key it does not hold fails, as the call would have
        let native = |body: &mut Vec<Statement>, schema: Option<&Json>| {
            code::rewrite(body, &mut |value| {
                if matches!(value, Expr::Name(name) if name == random_name(lang)) {
                    *value = Expr::from("context").member("random");
                }
                if let Expr::Call { function, args, .. } = value
                    && matches!(args.last(), Some(Expr::Member(base, field)) if field == "random" && **base == Expr::from("context"))
                    && let Some(method) = match function.as_op() {
                        Some(Op::Sample) => Some("sample"),
                        Some(Op::Chance) if matches!(args.first(), Some(Expr::Number(_))) => Some("chance"),
                        _ => None,
                    }
                {
                    args.pop();
                    **function = Expr::from("context").member(method);
                    return;
                }
                if let Some((Op::Boolean, [test])) = value.operation()
                    && matches!(
                        test.operation(),
                        Some((Op::Contains | Op::StartsWith | Op::EndsWith | Op::Equal | Op::Chance, _))
                    )
                {
                    *value = test.clone();
                    return;
                }
                if let Some((Op::Num, [Expr::Number(n)])) = value.operation() {
                    *value = Expr::number(n);
                    return;
                }
                let Expr::Call { function, args, .. } = value else { return };
                if !matches!(&**function, Expr::Op(Op::Index)) {
                    return;
                }
                let [base, key] = &args[..] else { return };
                // keep the missing key check for dynamic keys
                let direct = match (base, key) {
                    (Expr::Call { function, .. }, Expr::String(key)) => match base.operation() {
                        Some((Op::Index, [Expr::Name(table), _])) => {
                            row_fields.get(table).is_some_and(|keys| keys.contains(key))
                        }
                        _ => {
                            matches!(&**function, Expr::Name(name) if member_fields.get(name).is_some_and(|fields| fields.contains(key)))
                        }
                    },
                    (Expr::Name(name), Expr::String(key)) if name == "request" => {
                        lang == ScorerLang::Python || schema.is_some_and(|s| s["properties"].get(key).is_some())
                    }
                    (Expr::Name(name), _) => lang == ScorerLang::Python && tables.contains(name),
                    (Expr::Index(owner, _), Expr::String(_)) => {
                        lang == ScorerLang::Python && matches!(&**owner,Expr::Name(name) if tables.contains(name))
                    }
                    _ => false,
                };
                if direct {
                    *value = base.clone().index(key.clone());
                }
            });
        };
        for mut member in system.members {
            member.name = cased(&member.name, lang);
            native(&mut member.body, None);
            known.functions.push(member);
        }
        for (span, mut asked, prepare) in system.tools {
            // the step that is this tool, which says what the function is called and what it is handed
            // two steps can share a span name, so the one taken is the first still waiting on its system
            let step = functions.iter_mut().position(|function| {
                let [
                    Statement::Variable(Variable::Declare {
                        value: Expr::Call { function: traced, args, .. },
                        ..
                    }),
                    Statement::TraceScope { body, .. },
                ] = &mut function.body[..]
                else {
                    return false;
                };
                let mut waiting = false;
                code::rewrite(body, &mut |value| {
                    waiting |= matches!(value, Expr::Call { function, .. } if matches!(&**function, Expr::Name(name) if name == SERVED_CALL));
                });
                waiting
                    && matches!(&**traced, Expr::Member(_, method) if method == "trace")
                    && matches!(&args[..], [Expr::String(found), Expr::String(kind), ..] if *found == span && kind == "tool")
            });
            let Some(step) = step else { continue };
            let step = &mut functions[step];
            asked.name = step.name.clone();
            let [_, Statement::TraceScope { body, .. }] = &mut step.body[..] else {
                unreachable!("the step was matched above")
            };
            let request = body.iter().find_map(|statement| match statement {
                Statement::Variable(Variable::Declare {
                    name, value, annotation, ..
                }) if name == "request" => {
                    let passed = |parameter: &&code::Parameter| matches!(value, Expr::Name(name) if *name == parameter.name);
                    let named = (step.parameters.iter())
                        .find(passed)
                        .and_then(|parameter| parameter.annotation.clone());
                    Some(named.or_else(|| annotation.clone()))
                }
                _ => None,
            });
            let Some(annotation) = request else {
                return Err(format!(
                    "the tool `{span}` of a system keeps what it is asked with as its request"
                ));
            };
            // a call asked with nothing still hands the system a request
            asked.parameters[0].annotation = match lang {
                ScorerLang::Typescript => annotation.or_else(|| Some("Record<string, unknown>".into())),
                ScorerLang::Python => annotation,
            };
            // the system's function takes the tool's own name where that reads as one, and two steps
            // that ask the same thing of the system share the function
            let schema = asked.parameters[0].annotation.as_ref().and_then(|annotation| {
                contracts
                    .iter()
                    .find(|(name, _)| name == annotation)
                    .map(|(_, schema)| schema)
            });
            let reply = typing::tool_reply(&asked.body, &known.constants, schema, lang);
            // read-only tables give us plain numbers, even in typescript
            let plain_lookup = matches!(asked.body.as_slice(), [Statement::Return(Expr::Call {function, args, ..})]
                if function.called() == Some("_snapshot")
                && matches!(args.first().and_then(Expr::operation), Some((Op::Index, [Expr::Name(table), _]))
                    if tables.contains(table) && !known.open.contains(table)));
            native(&mut asked.body, schema);
            name_record_reads(&mut asked.body, &tables, lang);
            let stated = cased(&span, lang);
            let plain = span.starts_with(|first: char| first.is_ascii_lowercase())
                && span
                    .chars()
                    .all(|part| part.is_ascii_lowercase() || part.is_ascii_digit() || part == '_')
                && !reserved().contains(&stated);
            let same = |function: &code::Function| function.body == asked.body && function.parameters == asked.parameters;
            let shared = (known.functions.iter()).any(|function| function.name == stated && same(function));
            if plain && (shared || !known.functions.iter().any(|function| function.name == stated)) {
                asked.name = stated;
            }
            let calls = Expr::call(
                Expr::from(name.as_str()).member(asked.name.as_str()),
                vec!["request".into(), "context".into()],
            );
            code::rewrite(body, &mut |value| {
                if matches!(value, Expr::Call { function, .. } if matches!(&**function, Expr::Name(name) if name == SERVED_CALL))
                {
                    *value = calls.clone();
                }
            });
            // reuse the reply type unless error handling changes it
            let forwards = matches!(body.last(), Some(Statement::Return(Expr::Name(name))) if name == "result")
                && body.iter().any(|step| matches!(step, Statement::Variable(Variable::Declare {name, value, mutable:false, ..})
                    if name == "result" && (value == &calls || matches!(value.operation(), Some((Op::Value, [call])) if call == &calls))));
            trace_invocation(body, &calls, lang, forwards);
            if forwards && plain_lookup {
                plain_lookups.insert(step.name.clone());
            }
            if let Some(prepare) = prepare {
                let wait = Expr::call(Expr::from(name.as_str()).member(prepare), vec!["context".into()]);
                step.body.insert(0, Statement::Evaluate(wait));
            }
            // a tool written once in a graph that is used several times is one function of the system
            if let Some(existing) = known.functions.iter().find(|function| function.name == asked.name) {
                if forwards && existing.returns.is_some() {
                    step.returns.clone_from(&existing.returns);
                }
                continue;
            }
            if let Some(reply) = reply {
                let label = asked
                    .name
                    .split('_')
                    .filter(|p| !p.is_empty())
                    .map(|p| p[..1].to_ascii_uppercase() + &p[1..])
                    .collect::<String>();
                let base = format!("{label}Reply");
                let mut name = base.clone();
                let mut suffix = 2;
                while contracts.iter().any(|(existing, _)| existing == &name) {
                    name = format!("{base}{suffix}");
                    suffix += 1;
                }
                if let Some(record) = reply.get("anyOf").and_then(|types| types.get(0)) {
                    contracts.push((name.clone(), record.clone()));
                    let empty = if lang == ScorerLang::Python { "None" } else { "null" };
                    asked.returns = Some(format!("{name} | {empty}"));
                } else {
                    contracts.push((name.clone(), reply));
                    asked.returns = Some(name);
                }
            }
            if forwards && asked.returns.is_some() {
                step.returns.clone_from(&asked.returns);
            }
            known.functions.push(asked);
        }
        modules.push(known);
    }
    reply_reads(functions, &contracts[first_reply..], &plain_lookups, lang);
    Ok(modules)
}

// no separate record type for a nullable reply
fn reply_reads(functions: &mut [code::Function], contracts: &[(String, Json)], plain: &HashSet<String>, lang: ScorerLang) {
    use std::collections::HashMap;
    let replies: HashMap<_, _> = functions
        .iter()
        .filter_map(|step| {
            let annotation = step.returns.as_ref()?;
            let (name, schema) = contracts.iter().find(|(name, _)| name == annotation)?;
            Some((step.name.clone(), (name, &schema["properties"], plain.contains(&step.name))))
        })
        .collect();
    if replies.is_empty() {
        return;
    }
    let Some(entry) = functions.iter().find(|f| f.name == details_name(lang)) else {
        return;
    };
    let mut locals = HashMap::new();
    if let Some(Statement::TraceScope { body, .. }) = entry.body.iter().find(|s| matches!(s, Statement::TraceScope { .. })) {
        for step in body {
            if let Statement::Variable(Variable::Declare {
                name,
                value: Expr::Call { function, .. },
                mutable: false,
                ..
            }) = step
                && let Expr::Name(tool) = &**function
                && let Some(record) = replies.get(tool)
            {
                locals.insert(name.clone(), *record);
            }
        }
    }
    if locals.is_empty() {
        return;
    }
    // all callers need to agree on the type
    let mut passed = HashMap::new();
    for caller in functions.iter_mut() {
        let root = caller.name == details_name(lang);
        code::rewrite(&mut caller.body, &mut |expr| {
            if let Expr::Call { function, args, .. } = expr
                && let Expr::Name(name) = &**function
            {
                for (i, arg) in args.iter().enumerate() {
                    let record = match arg {
                        Expr::Name(key) if root => locals.get(key).copied(),
                        _ => None,
                    };
                    passed
                        .entry((name.clone(), i))
                        .and_modify(|known| {
                            if *known != record {
                                *known = None;
                            }
                        })
                        .or_insert(record);
                }
            }
        });
    }
    for step in functions {
        let mut records = if step.name == details_name(lang) {
            locals.clone()
        } else {
            HashMap::new()
        };
        for (i, param) in step.parameters.iter_mut().enumerate() {
            if let Some(Some(record)) = passed.get(&(step.name.clone(), i))
                && matches!(param.annotation.as_deref(), None | Some("Any" | "unknown"))
            {
                param.annotation = Some(record.0.clone());
                records.insert(param.name.clone(), *record);
            }
        }
        if records.is_empty() {
            continue;
        }
        let field = |expr: &Expr| {
            if let Expr::Index(owner, key) = expr
                && let (Expr::Name(owner), Expr::String(key)) = (&**owner, &**key)
                && let Some((_, fields, plain)) = records.get(owner)
            {
                return Some((&fields[key]["type"], *plain));
            }
            None
        };
        code::rewrite(&mut step.body, &mut |expr| {
            if let Some((Op::Index, [Expr::Name(record), Expr::String(key)])) = expr.operation()
                && records.get(record).is_some_and(|(_, fields, _)| fields.get(key).is_some())
            {
                *expr = Expr::Name(record.clone()).index(Expr::string(key));
            } else if let Some((Op::Equal, [left, right @ Expr::String(_)])) = expr.operation()
                && field(left).is_some_and(|(ty, _)| ty == "string")
            {
                *expr = left.clone().binary(BinOp::Eq, right.clone());
            } else if let Some((Op::Text, [value])) = expr.operation()
                && field(value).is_some_and(|(ty, _)| ty == "string")
            {
                *expr = value.clone();
            } else if let Expr::Call { function, args, .. } = expr
                && function.called() == Some("_decimal")
                && let [product, Expr::Number(places)] = args.as_slice()
                && places == "2"
                && let Some((Op::Arithmetic, [Expr::String(op), price, factor @ Expr::Number(rate)])) = product.operation()
                && op == "*"
                && rate.parse::<f64>().is_ok_and(|n| n.abs() < 1.0 && n != 0.0)
                && field(price).is_some_and(|(ty, plain)| plain && (ty == "number" || ty == "integer"))
                && matches!(price, Expr::Index(_,key) if matches!(&**key, Expr::String(k) if matches!(k.as_str(), "price" | "amount" | "cost")))
            {
                let round = if lang == ScorerLang::Python {
                    "round_currency"
                } else {
                    "roundCurrency"
                };
                *expr = Expr::call(round, vec![price.clone().binary(BinOp::Mul, factor.clone())]);
            }
        });
    }
}

fn scope_expr(name: &str, kind: &str, parent: Expr) -> Expr {
    Expr::New {
        class: "Span".into(),
        args: vec![Expr::string(name), Expr::string(kind), parent, "logger".into()],
    }
}

// The types of the values an agent holds, settled once dependency ordering has established execution order.
mod typing {
    use super::*;
    use std::collections::HashMap;
    #[derive(Clone, Debug)]
    enum Type {
        Unknown,
        Span(HashMap<String, Type>, HashMap<String, Type>),
        List(Box<Type>),
        Product(Box<Step>),
        Value,
        Optional(Box<Type>),
        Null,
        Bool,
        Integer(i128, i128),
        // a finite number within bounds, whole or not
        Real(f64, f64),
        Number,
        String,
        // a list written item by item, where a `Rest` stands for any number of items
        Array(Vec<Type>),
        Rest(Box<Type>),
        Object(HashMap<String, Type>),
        Deferred(Box<Type>),
    }
    #[derive(Clone, Default)]
    struct Environment {
        names: HashMap<String, Type>,
        fields: HashMap<(String, String), (Expr, Type)>,
        outputs: HashMap<String, (Expr, Type)>,
        eager: HashSet<String>,
        labels: HashMap<(String, String), String>,
        pending: HashMap<String, Expr>,
        captured: HashSet<String>,
        returns: HashMap<String, Type>,
        exports: HashMap<String, Vec<String>>,
        // the steps inside a step that are read from outside it
        nested: HashMap<String, Vec<String>>,
        // what each step that ran here hands back
        steps: HashMap<String, Type>,
        // the steps declared here or around here that take their span, which the blocks inside call too
        lifted: HashMap<String, Lifted>,
        input: Option<Type>,
        types: std::rc::Rc<std::cell::RefCell<HashMap<String, Type>>>,
        // what the provider helpers return
        counts: Counts,
    }
    type Counts = std::rc::Rc<Results>;
    // the provider helpers that return a count, and the operations of a helper that return text
    #[derive(Default)]
    struct Results {
        counts: HashSet<&'static str>,
        texts: HashSet<(&'static str, &'static str)>,
        // the provider helpers that return plain data
        plain: HashSet<&'static str>,
        // every helper the agent calls, for what each says of its own calls
        helpers: Vec<crate::mocking::Helper>,
    }
    impl Results {
        // the helper a call is to, and the arguments the function it serves was called with
        fn called<'a>(&self, name: &str, args: &'a [Expr]) -> Option<(&crate::mocking::Helper, &'a [Expr])> {
            let source = |value: &Expr| {
                matches!(value, Expr::Name(name) if name == "random_source" || name == "randomSource")
                    || matches!(value, Expr::Member(target, field) if field == "random" && matches!(&**target, Expr::Name(name) if name == "context"))
            };
            self.helpers.iter().find_map(|helper| {
                if helper.name != name {
                    return None;
                }
                // the random source follows the arguments
                let given = match args.split_last() {
                    Some((last, given)) if helper.random && source(last) => given,
                    _ if helper.random => return None,
                    _ => args,
                };
                match helper.operation {
                    None => Some((helper, given)),
                    Some(operation) => match given {
                        [Expr::String(found), Expr::Array(given)] if found == operation => Some((helper, given.as_slice())),
                        _ => None,
                    },
                }
            })
        }
    }
    const SAFE: i128 = 9_007_199_254_740_991;
    // the bounds of a number that has them
    fn span(kind: &Type) -> Option<(f64, f64)> {
        match kind {
            Type::Integer(low, high) => Some((*low as f64, *high as f64)),
            Type::Real(low, high) => Some((*low, *high)),
            _ => None,
        }
    }
    // whether a number stays where both languages hold it exactly
    fn safe(kind: &Type) -> bool {
        span(kind).is_some_and(|(low, high)| low >= -(SAFE as f64) && high <= SAFE as f64)
    }
    // what a helper is told of a value, which a written value says more of than its type
    fn fact(value: &Expr, kind: &Type) -> crate::mocking::Known {
        use crate::mocking::Known;
        match (value, kind) {
            (Expr::String(text), _) => Known::Text(Some(text.clone())),
            (Expr::Number(_) | Expr::Call { .. }, _) if written(value).is_some() => {
                let number = written(value).unwrap();
                Known::Number {
                    low: number,
                    high: number,
                    whole: matches!(value, Expr::Number(text) if text.parse::<i128>().is_ok()),
                }
            }
            (Expr::Array(items), Type::Array(kinds))
                if items.len() == kinds.len() && !items.iter().any(|item| matches!(item, Expr::Spread(_))) =>
            {
                Known::Items(items.iter().zip(kinds).map(|(item, kind)| fact(item, kind)).collect())
            }
            (Expr::Object(fields), Type::Object(kinds)) => Known::Object(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), fact(value, kinds.get(key).unwrap_or(&Type::Unknown))))
                    .collect(),
            ),
            (_, kind) => told(kind),
        }
    }
    fn told(kind: &Type) -> crate::mocking::Known {
        use crate::mocking::Known;
        match kind {
            Type::Unknown | Type::Deferred(_) | Type::Span(..) | Type::Product(_) => Known::Unknown,
            Type::Value => Known::Plain,
            Type::Null => Known::Null,
            Type::Bool => Known::Bool,
            Type::String => Known::Text(None),
            Type::Integer(low, high) => Known::whole(*low as f64, *high as f64),
            Type::Real(low, high) => Known::Number {
                low: *low,
                high: *high,
                whole: false,
            },
            Type::Number => Known::NUMBER,
            Type::Array(items) => Known::Items(items.iter().map(told).collect()),
            Type::Rest(item) => Known::Run(Box::new(told(item))),
            Type::List(item) => Known::List(Box::new(told(item))),
            Type::Object(fields) => Known::Object(fields.iter().map(|(key, kind)| (key.clone(), told(kind))).collect()),
            Type::Optional(inner) => Known::Maybe(Box::new(told(inner))),
        }
    }
    // the type of what a helper says it returns
    fn learned(known: &crate::mocking::Known) -> Type {
        use crate::mocking::Known;
        match known {
            Known::Unknown => Type::Unknown,
            Known::Plain => Type::Value,
            Known::Null => Type::Null,
            Known::Bool => Type::Bool,
            Known::Text(_) => Type::String,
            Known::Number { low, high, whole } => {
                let held = low.is_finite() && high.is_finite() && low.abs() < 1e300 && high.abs() < 1e300;
                match (held, whole) {
                    (true, true) if low.abs() < 1e30 && high.abs() < 1e30 => Type::Integer(*low as i128, *high as i128),
                    (true, _) => Type::Real(*low, *high),
                    _ => Type::Number,
                }
            }
            Known::Items(items) => Type::Array(items.iter().map(learned).collect()),
            Known::Run(item) => Type::Rest(Box::new(learned(item))),
            Known::List(item) => Type::List(Box::new(learned(item))),
            Known::Object(fields) => Type::Object(fields.iter().map(|(key, known)| (key.clone(), learned(known))).collect()),
            Known::Maybe(inner) => match learned(inner) {
                Type::Unknown => Type::Unknown,
                inner => Type::Optional(Box::new(inner)),
            },
        }
    }
    // what a step hands back, which is its output alone unless something else of it is read
    #[derive(Clone, Debug)]
    struct Step {
        output: Type,
        fields: HashMap<String, Type>,
        children: HashMap<String, (String, Type)>,
    }
    impl Step {
        fn bundled(&self) -> bool {
            self.fields.keys().any(|key| key != "output") || !self.children.is_empty()
        }
        fn shape(&self) -> Type {
            if !self.bundled() {
                return self.output.clone();
            }
            Type::Object(
                (self.fields.iter())
                    .map(|(key, kind)| (export_name(key).to_string(), kind.clone()))
                    .chain(self.children.values().cloned())
                    .collect(),
            )
        }
    }
    #[derive(Clone)]
    struct Lifted {
        frame: String,
        constructor: Expr,
        result: String,
        span: Type,
        step: Step,
    }
    fn schema(value: &Expr, nullable: &HashSet<String>) -> Option<Json> {
        Some(match value {
            Expr::String(_) => json!({"type":"string"}),
            Expr::Number(_) => json!({"type":"number"}),
            Expr::Bool(_) => json!({"type":"boolean"}),
            Expr::Null => return None,
            Expr::Object(fields) => {
                let mut properties = serde_json::Map::new();
                for (key, value) in fields {
                    let mut property = schema(value, nullable)?;
                    if nullable.contains(key) {
                        property = json!({"anyOf":[property,{"type":"null"}]});
                    }
                    properties.insert(key.clone(), property);
                }
                json!({"type":"object", "properties":properties})
            }
            Expr::Array(items) if !items.is_empty() => {
                let first = schema(&items[0], nullable)?;
                if items
                    .iter()
                    .skip(1)
                    .any(|item| schema(item, nullable).as_ref() != Some(&first))
                {
                    return None;
                }
                json!({"type":"array", "items":first})
            }
            _ => return None,
        })
    }
    fn schema_type(schema: &Json) -> Type {
        if let Some(items) = schema.get("anyOf").and_then(Json::as_array) {
            return Type::Optional(Box::new(schema_type(&items[0])));
        }
        match schema["type"].as_str() {
            Some("string") => Type::String,
            Some("number") => Type::Number,
            Some("integer") => Type::Integer(i128::from(i64::MIN), i128::from(i64::MAX)),
            Some("boolean") => Type::Bool,
            Some("null") => Type::Null,
            Some("array") => Type::List(Box::new(schema_type(&schema["items"]))),
            Some("object") => Type::Object(
                schema["properties"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), schema_type(v)))
                    .collect(),
            ),
            _ => Type::Unknown,
        }
    }
    fn schema_expr(schema: &Json) -> Expr {
        match schema {
            Json::Null => Expr::Null,
            Json::Bool(v) => Expr::Bool(*v),
            Json::Number(v) => Expr::number(v),
            Json::String(v) => Expr::string(v),
            Json::Array(items) => Expr::Array(items.iter().map(schema_expr).collect()),
            Json::Object(fields) => Expr::Object(fields.iter().map(|(k, v)| (k.clone(), schema_expr(v))).collect()),
        }
    }
    pub(crate) fn functions(
        functions: &mut Vec<code::Function>,
        lang: ScorerLang,
        numbered: &[(String, String)],
        helpers: &[crate::mocking::Helper],
    ) -> Vec<(String, Json)> {
        let counts: Counts = std::rc::Rc::new(Results {
            counts: (helpers.iter())
                .filter(|helper| helper.counts)
                .map(|helper| helper.name)
                .collect(),
            texts: (helpers.iter())
                .filter(|helper| helper.texts)
                .filter_map(|helper| Some((helper.name, helper.operation?)))
                .collect(),
            plain: (helpers.iter())
                .filter(|helper| helper.plain)
                .map(|helper| helper.name)
                .collect(),
            helpers: helpers.to_vec(),
        });
        let mut nullable = HashSet::new();
        let mut accessed = HashSet::new();
        for f in functions.iter_mut() {
            code::rewrite(&mut f.body, &mut |value| {
                if let Expr::Call { function, args, .. } = value
                    && matches!(&**function, Expr::Op(Op::Index))
                    && let Some(Expr::String(key)) = args.get(1)
                {
                    accessed.insert(key.clone());
                }
                if let Expr::Call { function, args, .. } = value
                    && matches!(&**function, Expr::Op(Op::Equal))
                    && args.iter().any(|arg| matches!(arg, Expr::Null))
                {
                    for arg in args {
                        if let Expr::Call { function, args, .. } = arg
                            && matches!(&**function, Expr::Op(Op::Index))
                            && let Some(Expr::String(key)) = args.get(1)
                        {
                            nullable.insert(key.clone());
                        }
                    }
                }
            });
        }
        let mut input_schema = None;
        code::rewrite(&mut functions[0].body, &mut |value| {
            if let Expr::Call { function, keywords, .. } = value
                && matches!(&**function, Expr::Member(target, method) if method == "log" && matches!(&**target, Expr::Name(n) if n == "root"))
                && let Some((_, Expr::Call { args, .. })) = keywords.iter().find(|(key, _)| key == "input")
                && let Some(Expr::Conditional { yes, .. }) = args.first()
            {
                input_schema = schema(yes, &nullable);
            }
        });
        fn consumed(schema: &mut Json, accessed: &HashSet<String>) -> bool {
            if schema["type"] == "array" {
                return consumed(&mut schema["items"], accessed);
            }
            if let Some(properties) = schema.get_mut("properties").and_then(Json::as_object_mut) {
                properties.retain(|key, _| accessed.contains(key));
                return !properties.is_empty();
            }
            false
        }
        if input_schema.as_mut().is_some_and(|schema| !consumed(schema, &accessed)) {
            input_schema = None;
        }
        let input_type = input_schema.as_ref().map(schema_type);
        fn collect(body: &[Statement], used: &mut HashSet<String>, frames: &mut Vec<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, value, .. }) => {
                        used.insert(name.clone());
                        if matches!(value,Expr::New{class,..} if class=="Span") {
                            frames.push(name.clone());
                        }
                    }
                    Statement::Function(f) => {
                        used.insert(f.name.clone());
                        for p in &f.parameters {
                            used.insert(p.name.clone());
                        }
                        collect(&f.body, used, frames);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        collect(body, used, frames)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        collect(then_body, used, frames);
                        collect(else_body, used, frames);
                    }
                    _ => {}
                }
            }
        }
        // Bind a deferred value in its sole consumer when that consumer is invoked
        // exactly once. Evaluation remains deferred until the original first read.
        // A value read only by one that moved follows it, so this runs until nothing moves.
        fn localize(body: &mut Vec<Statement>) {
            while localize_once(body) {}
            for statement in body {
                match statement {
                    Statement::Function(f) => localize(&mut f.body),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        localize(body)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        localize(then_body);
                        localize(else_body);
                    }
                    _ => {}
                }
            }
        }
        fn localize_once(body: &mut Vec<Statement>) -> bool {
            let mut moved = false;
            // moved values keep the order they were declared in, and those moved later are read by those moved before
            let mut placed: HashMap<String, usize> = HashMap::new();
            let candidates: Vec<_> = body
                .iter()
                .filter_map(|s| match s {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Call { function, .. },
                        ..
                    }) if matches!(&**function, Expr::Op(Op::Lazy)) => Some(name.clone()),
                    _ => None,
                })
                .collect();
            for name in candidates {
                let mut consumers = Vec::new();
                let mut outside = false;
                for statement in body.iter() {
                    match statement {
                        Statement::Function(f) if code::references(&f.body).contains(&Dependency::Variable(name.clone())) => {
                            consumers.push(f.name.clone())
                        }
                        Statement::Function(_) => {}
                        Statement::Variable(Variable::Declare { name: n, .. }) if n == &name => {}
                        other => {
                            outside |=
                                code::references(std::slice::from_ref(other)).contains(&Dependency::Variable(name.clone()))
                        }
                    }
                }
                if outside || consumers.len() != 1 {
                    continue;
                }
                let consumer = &consumers[0];
                let mut calls = 0;
                for statement in body.iter().filter(|s| !matches!(s, Statement::Function(_))) {
                    code::rewrite(&mut [statement.clone()], &mut |e| {
                        if matches!(e, Expr::Call { function, .. } if matches!(&**function, Expr::Name(n) if n == consumer)) {
                            calls += 1;
                        }
                    });
                }
                if calls != 1 {
                    continue;
                }
                let Some(index) = body.iter().position(|s| matches!(s, Statement::Function(f) if &f.name == consumer && f.parameters.is_empty() && matches!(f.body.get(1), Some(Statement::TraceScope { .. })))) else { continue; };
                let declaration = body
                    .iter()
                    .find(|s| matches!(s, Statement::Variable(Variable::Declare { name: n, .. }) if n == &name))
                    .unwrap()
                    .clone();
                let place = placed.entry(consumer.clone()).or_default();
                if let Statement::Function(f) = &mut body[index]
                    && let Statement::TraceScope { body, .. } = &mut f.body[1]
                {
                    body.insert(*place, declaration);
                    *place += 1;
                }
                body.retain(|s| !matches!(s, Statement::Variable(Variable::Declare { name: n, .. }) if n == &name));
                moved = true;
            }
            moved
        }
        // a deferred value nothing reads is never computed, so it is not printed
        fn unread(body: &mut Vec<Statement>, read: &HashSet<String>) {
            body.retain(|statement| {
                !matches!(statement, Statement::Variable(Variable::Declare { name, value: Expr::Call { function, .. }, .. })
                    if matches!(&**function, Expr::Op(Op::Lazy)) && !read.contains(name))
            });
            for statement in body {
                match statement {
                    Statement::Function(function) => unread(&mut function.body, read),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        unread(body, read)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        unread(then_body, read);
                        unread(else_body, read);
                    }
                    _ => {}
                }
            }
        }
        loop {
            let mut read = HashSet::new();
            let mut declared = 0;
            for function in functions.iter_mut() {
                code::rewrite(&mut function.body, &mut |value| {
                    if let Expr::Name(name) = value {
                        read.insert(name.clone());
                    }
                });
            }
            let count = |functions: &[code::Function]| {
                let mut total = 0;
                for function in functions {
                    let mut body = function.body.clone();
                    code::rewrite(&mut body, &mut |value| {
                        if matches!(value, Expr::Call { function, .. } if matches!(&**function, Expr::Op(Op::Lazy))) {
                            total += 1;
                        }
                    });
                }
                total
            };
            declared += count(functions);
            for function in functions.iter_mut() {
                unread(&mut function.body, &read);
            }
            if count(functions) == declared {
                break;
            }
        }
        for function in functions.iter_mut() {
            localize(&mut function.body);
        }
        fn exported_fields(
            body: &[Statement],
            ancestors: &[String],
            exports: &mut HashMap<String, Vec<String>>,
            nested: &mut HashMap<String, Vec<String>>,
        ) {
            for statement in body {
                match statement {
                    Statement::Function(function) => {
                        let mut ancestors = ancestors.to_vec();
                        if let Some(Statement::Variable(Variable::Declare {
                            name,
                            value: Expr::New { class, .. },
                            ..
                        })) = function.body.first()
                            && class == "Span"
                        {
                            ancestors.push(name.clone());
                        }
                        exported_fields(&function.body, &ancestors, exports, nested);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        exported_fields(body, ancestors, exports, nested)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        exported_fields(then_body, ancestors, exports, nested);
                        exported_fields(else_body, ancestors, exports, nested);
                    }
                    other => code::rewrite(&mut [other.clone()], &mut |value| {
                        let (found, frame, key) = match value {
                            Expr::Read {
                                dependency: Dependency::Field(frame, field),
                                ..
                            } => (&mut *exports, frame, field),
                            Expr::Read {
                                dependency: Dependency::Child(frame, child),
                                ..
                            } => (&mut *nested, frame, child),
                            _ => return,
                        };
                        let frame = frame.strip_suffix("_selected").unwrap_or(frame).to_string();
                        if !ancestors.contains(&frame) {
                            let keys = found.entry(frame).or_default();
                            if !keys.contains(key) {
                                keys.push(key.clone());
                                keys.sort();
                            }
                        }
                    }),
                }
            }
        }
        let mut exports = HashMap::new();
        let mut nested = HashMap::new();
        for function in functions.iter() {
            exported_fields(&function.body, &["root".into()], &mut exports, &mut nested);
        }
        let mut used = HashSet::new();
        let mut frames = Vec::new();
        for function in functions.iter() {
            used.insert(function.name.clone());
            for p in &function.parameters {
                used.insert(p.name.clone());
            }
            collect(&function.body, &mut used, &mut frames);
        }
        let mut labels = HashMap::new();
        for frame in frames {
            for key in ["input", "output"] {
                let base = field_name(&frame, key, lang);
                let mut name = base.clone();
                let mut n = 2;
                while !used.insert(name.clone()) {
                    name = if lang == ScorerLang::Python {
                        format!("{base}_{n}")
                    } else {
                        format!("{base}{n}")
                    };
                    n += 1;
                }
                labels.insert((frame.clone(), key.into()), name);
            }
        }
        let types = std::rc::Rc::new(std::cell::RefCell::new(HashMap::new()));
        for function in functions.iter_mut() {
            let mut env = Environment {
                labels: labels.clone(),
                exports: exports.clone(),
                nested: nested.clone(),
                input: input_type.clone(),
                types: types.clone(),
                counts: counts.clone(),
                ..Environment::default()
            };
            // what a caller passes in is plain data
            env.names.insert("input".into(), Type::Value);
            function.body = block(std::mem::take(&mut function.body), &mut env, lang, None);
        }
        own_traces(functions);
        for function in functions.iter_mut() {
            code::rewrite(&mut function.body, &mut |value| {
                if let Expr::New { class, args } = value
                    && class == "Span"
                    && args.len() >= 4
                    && !matches!(args[2], Expr::Null)
                {
                    args[3] = Expr::Null;
                }
            });
        }
        observe(functions, lang);
        eager_values(functions, &types.borrow(), &counts, lang);
        settle(functions, &types, &counts, lang);
        pure_functions(functions);
        hoist(functions, lang);
        let mut contracts = Vec::new();
        if let Some(schema) = &input_schema {
            contracts.push(("AgentInput".into(), schema.clone()));
        }
        let handed = declared_types(functions, &mut types.borrow_mut(), &counts, lang);
        annotate(functions, &types.borrow(), &handed, &counts, &mut contracts, lang);
        expand_results(functions, lang, &types.borrow(), &counts);
        local_names(functions, lang, numbered);
        native_locals(functions, &types.borrow(), &contracts, &counts, lang);
        if lang == ScorerLang::Typescript {
            written_durations(functions);
        }
        idioms(functions, lang);
        request_parameters(functions, lang);
        aliases(functions);
        handed_on(functions);
        arithmetic_steps(functions, lang);
        silent_steps(functions, lang);
        whole_objects(functions, &counts.helpers);
        read_from_results(functions, lang);
        apart_from_steps(functions, lang);
        // A step reached along more than one path is one function, however many places call it.
        loop {
            let same = |a: &code::Function, b: &code::Function| {
                let shape = |function: &code::Function| format!("{:?}", (&function.parameters, &function.body));
                !a.exported && !b.exported && !a.name.starts_with('_') && !b.name.starts_with('_') && shape(a) == shape(b)
            };
            let mut merged = None;
            'search: for first in 0..functions.len() {
                for second in first + 1..functions.len() {
                    if same(&functions[first], &functions[second]) {
                        merged = Some((functions[first].name.clone(), second));
                        break 'search;
                    }
                }
            }
            let Some((kept, dropped)) = merged else { break };
            let dropped = functions.remove(dropped).name;
            for function in functions.iter_mut() {
                code::rewrite(&mut function.body, &mut |value| {
                    if matches!(value, Expr::Name(name) if *name == dropped) {
                        *value = Expr::Name(kept.clone());
                    }
                });
            }
        }
        // A parameter its function never reads is not passed.
        fn inert(value: &Expr) -> bool {
            match value {
                Expr::Name(_) | Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
                Expr::Index(target, index) => inert(target) && inert(index),
                Expr::Member(target, _) => inert(target),
                Expr::Binary { left, right, .. } => inert(left) && inert(right),
                _ => false,
            }
        }
        loop {
            let mut unused = None;
            'search: for function in functions.iter() {
                if function.exported || function.name.starts_with('_') {
                    continue;
                }
                let mut read = HashSet::new();
                code::rewrite(&mut function.body.clone(), &mut |value| {
                    if let Expr::Name(name) = value {
                        read.insert(name.clone());
                    }
                });
                for (index, parameter) in function.parameters.iter().enumerate() {
                    if !parameter.members.is_empty() || parameter.keyword_only || read.contains(&parameter.name) {
                        continue;
                    }
                    // every caller must pass something that costs nothing to leave out
                    let mut removable = true;
                    for caller in functions.iter() {
                        code::rewrite(&mut caller.body.clone(), &mut |value| match value {
                            Expr::Call {
                                function: callee,
                                args,
                                keywords,
                            } if matches!(&**callee, Expr::Name(name) if *name == function.name) => {
                                removable &= keywords.is_empty() && args.get(index).is_some_and(inert);
                            }
                            _ => {}
                        });
                    }
                    // a function handed on by name is called with arguments this pass cannot see
                    let mut calls = 0;
                    let mut mentions = 0;
                    for caller in functions.iter() {
                        code::rewrite(&mut caller.body.clone(), &mut |value| match value {
                            Expr::Call { function: callee, .. } if matches!(&**callee, Expr::Name(name) if *name == function.name) =>
                            {
                                calls += 1;
                            }
                            Expr::Name(name) if *name == function.name => mentions += 1,
                            _ => {}
                        });
                    }
                    if removable && mentions == calls {
                        unused = Some((function.name.clone(), index));
                        break 'search;
                    }
                }
            }
            let Some((name, index)) = unused else { break };
            for function in functions.iter_mut() {
                if function.name == name {
                    function.parameters.remove(index);
                }
                code::rewrite(&mut function.body, &mut |value| {
                    if let Expr::Call {
                        function: callee, args, ..
                    } = value
                        && matches!(&**callee, Expr::Name(callee) if *callee == name)
                        && index < args.len()
                    {
                        args.remove(index);
                    }
                });
            }
        }
        // a helper nothing calls any more is not printed
        loop {
            let called: HashSet<_> = functions
                .iter()
                .flat_map(|function| code::references(&function.body))
                .collect();
            let before = functions.len();
            functions.retain(|function| {
                function.exported
                    || function.name.starts_with('_')
                    || called.contains(&Dependency::Variable(function.name.clone()))
            });
            if functions.len() == before {
                break;
            }
        }
        for function in functions.iter_mut() {
            given_once(&mut function.body);
            handed_over(&mut function.body);
        }
        if let Some(schema) = input_schema {
            let name = if lang == ScorerLang::Python {
                "parse_input"
            } else {
                "parseInput"
            };
            let parameter = if lang == ScorerLang::Python {
                code::Parameter::new("value")
            } else {
                code::Parameter::new("value").typed("unknown")
            };
            let mut parse = code::Function::new(name, vec![parameter]);
            parse.returns = Some("AgentInput".into());
            parse.body.push(Statement::Return(Expr::call(
                "validate_input",
                vec!["value".into(), schema_expr(&schema)],
            )));
            if let Some(execute) = functions.iter_mut().find(|f| f.name == details_name(lang)) {
                let mut input = None;
                for statement in &mut execute.body {
                    if let Statement::TraceScope { body, .. } = statement
                        && let Some(index) = body.iter().position(|s| matches!(s, Statement::Variable(Variable::Declare { value: Expr::Call { function, .. }, .. }) if matches!(&**function, Expr::Name(n) if n == name)))
                    { input = Some(body.remove(index)); }
                }
                if let Some(mut input) = input {
                    if let Statement::Variable(Variable::Declare {
                        value: Expr::Call { args, .. },
                        ..
                    }) = &mut input
                        && let Some(Expr::Call {
                            function, args: values, ..
                        }) = args.first()
                        && matches!(&**function, Expr::Op(Op::Value))
                        && values.len() == 1
                    {
                        args[0] = values[0].clone();
                    }
                    execute.body.insert(0, input);
                }
            }
            functions.insert(0, parse);
            return contracts;
        }
        contracts
    }
    // A name an earlier pass knew only as plain data is what the finished code declares it with,
    // where every declaration of it says what that is.
    //
    // A step takes what its callers hand it. Where they hand it something other than what its
    // parameter's name holds elsewhere, the parameter is what they hand it, which is returned
    // by step and parameter.
    fn declared_types(
        functions: &[code::Function],
        types: &mut HashMap<String, Type>,
        counts: &Counts,
        lang: ScorerLang,
    ) -> HashMap<(String, String), Type> {
        fn vague(kind: &Type) -> bool {
            match kind {
                Type::Unknown | Type::Value => true,
                Type::List(kind) | Type::Rest(kind) | Type::Optional(kind) => vague(kind),
                Type::Array(items) => items.iter().any(vague),
                Type::Object(fields) => fields.values().any(vague),
                _ => false,
            }
        }
        // a name given another value later is not only what it was declared with
        fn declarations<'b>(body: &'b [Statement], found: &mut Vec<(&'b str, &'b Expr)>, given: &mut HashSet<&'b str>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, value, .. }) => found.push((name, value)),
                    Statement::Variable(Variable::Assign {
                        name: Expr::Name(name), ..
                    }) => {
                        given.insert(name);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        declarations(body, found, given)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        declarations(then_body, found, given);
                        declarations(else_body, found, given);
                    }
                    _ => {}
                }
            }
        }
        let (mut found, mut given) = (Vec::new(), HashSet::new());
        for function in functions {
            declarations(&function.body, &mut found, &mut given);
        }
        found.retain(|(name, value)| !given.contains(name) && !matches!(value, Expr::Null));
        // one name read through another settles once the other has
        let known = |types: &HashMap<String, Type>| Environment {
            names: types.clone(),
            returns: (types.iter())
                .filter_map(|(name, kind)| Some((name.strip_prefix('@')?.to_string(), kind.clone())))
                .collect(),
            counts: counts.clone(),
            ..Environment::default()
        };
        for _ in 0..4 {
            let env = known(types);
            let mut said: HashMap<&str, Option<Type>> = HashMap::new();
            for (name, value) in &found {
                if !types.get(*name).is_some_and(vague) {
                    continue;
                }
                let kind = expression((*value).clone(), &env, lang).1;
                let kind = (!vague(&kind) && materialized(&kind) && !matches!(kind, Type::Null)).then_some(kind);
                match said.remove(name) {
                    None => said.insert(name, kind),
                    Some(known) => said.insert(name, known.zip(kind).map(|(known, kind)| join(known, kind))),
                };
            }
            let settled: Vec<(String, Type)> = (said.into_iter())
                .filter_map(|(name, kind)| Some((name.to_string(), kind?)))
                .filter(|(_, kind)| !vague(kind))
                .collect();
            if settled.is_empty() {
                break;
            }
            types.extend(settled);
        }
        // A list that starts empty holds what is added to it. Once the names have settled, what each
        // addition is can be told, and the list holds that when every addition is an object told in full.
        fn additions<'b>(body: &'b [Statement], found: &mut Vec<(&'b str, &'b Expr)>) {
            for statement in body {
                match statement {
                    Statement::Evaluate(Expr::Call { function, args, .. }) => {
                        if let (Expr::Member(target, method), [added]) = (&**function, args.as_slice())
                            && (method == "append" || method == "push")
                            && let Expr::Name(list) = &**target
                        {
                            found.push((list, added));
                        }
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        additions(body, found)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        additions(then_body, found);
                        additions(else_body, found);
                    }
                    _ => {}
                }
            }
        }
        let mut added = Vec::new();
        for function in functions {
            additions(&function.body, &mut added);
        }
        let mut lists: Vec<(String, Type)> = Vec::new();
        for (name, _) in found
            .iter()
            .filter(|(_, value)| matches!(value, Expr::Array(items) if items.is_empty()))
        {
            let env = known(types);
            let kinds: Vec<Type> = (added.iter())
                .filter(|(list, _)| list == name)
                .map(|(_, added)| expression((*added).clone(), &env, lang).1)
                .collect();
            let told = |kind: &Type| matches!(kind, Type::Object(_)) && !vague(kind) && materialized(kind);
            // additions that do not carry the same fields are not one kind of thing
            let fields = |kind: &Type| -> Vec<String> {
                match kind {
                    Type::Object(fields) => {
                        let mut keys: Vec<String> = fields.keys().cloned().collect();
                        keys.sort_unstable();
                        keys
                    }
                    _ => Vec::new(),
                }
            };
            if kinds.is_empty() || !kinds.iter().all(told) || kinds.iter().any(|kind| fields(kind) != fields(&kinds[0])) {
                continue;
            }
            let item = kinds.into_iter().reduce(join).unwrap_or(Type::Unknown);
            if told(&item) && !lists.iter().any(|(known, _)| known == name) {
                lists.push((name.to_string(), Type::List(Box::new(item))));
            }
        }
        types.extend(lists.iter().cloned());
        let mut handed: HashMap<(String, String), Option<Type>> = HashMap::new();
        for caller in functions {
            let mut env = known(types);
            let (mut found, mut given) = (Vec::new(), HashSet::new());
            declarations(&caller.body, &mut found, &mut given);
            for (name, value) in found {
                let kind = expression(value.clone(), &env, lang).1;
                if !given.contains(name) && !vague(&kind) && materialized(&kind) && !matches!(kind, Type::Null) {
                    env.names.insert(name.to_string(), kind);
                }
            }
            env.names.extend(lists.iter().cloned());
            code::rewrite(&mut caller.body.clone(), &mut |value| {
                if let Expr::Call { function, args, .. } = value
                    && let Some(callee) = function.called()
                    && let Some(callee) = functions.iter().find(|function| function.name == *callee)
                {
                    for (parameter, arg) in callee.parameters.iter().zip(args.iter()) {
                        let Expr::Name(passed) = arg else { continue };
                        if parameter.name == "context" {
                            continue;
                        }
                        let kind = env
                            .names
                            .get(passed)
                            .filter(|kind| !vague(kind) && materialized(kind))
                            .cloned();
                        let key = (callee.name.clone(), parameter.name.clone());
                        match handed.remove(&key) {
                            None => handed.insert(key, kind),
                            Some(known) => handed.insert(key, known.zip(kind).map(|(known, kind)| join(known, kind))),
                        };
                    }
                }
            });
        }
        (handed.into_iter())
            .filter_map(|(key, kind)| Some((key, kind?)))
            .filter(|((_, parameter), kind)| !vague(kind) && types.get(parameter).map(type_schema) != Some(type_schema(kind)))
            .collect()
    }
    // shared fields only, plus null for refusals
    pub(super) fn tool_reply(
        body: &[Statement],
        tables: &[(String, Expr)],
        request: Option<&Json>,
        lang: ScorerLang,
    ) -> Option<Json> {
        fn infer(value: &Expr, env: &Environment, lang: ScorerLang) -> Type {
            let mut value = value.clone();
            code::rewrite_expr(&mut value, &mut |expr| {
                if let Expr::Call { function, args, .. } = expr
                    && matches!(&**function,Expr::Name(name) if name=="_snapshot")
                    && args.len() == 1
                {
                    *expr = args.remove(0);
                }
            });
            expression(value, env, lang).1
        }
        fn answers(body: &[Statement], mut env: Environment, lang: ScorerLang, out: &mut Vec<Type>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, value, .. }) if name == "result" => {
                        env.names.insert(name.clone(), infer(value, &env, lang));
                    }
                    Statement::Return(value) => out.push(infer(value, &env, lang)),
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        answers(then_body, env.clone(), lang, out);
                        if !else_body.is_empty() {
                            answers(else_body, env.clone(), lang, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut env = Environment::default();
        for (name, value) in tables {
            if !matches!(name.as_str(), "TIMING" | "CLOCK" | "STATE") {
                env.names.insert(name.clone(), expression(value.clone(), &env, lang).1);
            }
        }
        if let Some(request) = request {
            env.names.insert("request".into(), schema_type(request));
        }
        let mut kinds = Vec::new();
        answers(body, env, lang, &mut kinds);
        let kind = kinds.into_iter().reduce(join)?;
        let record = match &kind {
            Type::Optional(inner) => inner.as_ref(),
            other => other,
        };
        matches!(record,Type::Object(fields) if !fields.is_empty()).then(|| type_schema(&kind))
    }

    fn type_schema(kind: &Type) -> Json {
        match kind {
            Type::Null => json!({"type":"null"}),
            Type::Bool => json!({"type":"boolean"}),
            Type::String => json!({"type":"string"}),
            Type::Integer(..) => json!({"type":"integer"}),
            Type::Real(..) | Type::Number => json!({"type":"number"}),
            Type::Optional(inner) => json!({"anyOf":[type_schema(inner),{"type":"null"}]}),
            Type::Object(fields) => {
                json!({"type":"object", "properties": fields.iter().map(|(k,v)|(k.clone(),type_schema(v))).collect::<serde_json::Map<_,_>>()})
            }
            Type::Product(step) => type_schema(&step.shape()),
            Type::List(item) => json!({"type":"array","items":type_schema(item)}),
            Type::Rest(item) => type_schema(item),
            Type::Array(items) => {
                json!({"type":"array","items":type_schema(&items.iter().cloned().map(one).reduce(join).unwrap_or(Type::Unknown))})
            }
            _ => json!({}),
        }
    }
    fn annotate(
        functions: &mut [code::Function],
        types: &HashMap<String, Type>,
        handed: &HashMap<(String, String), Type>,
        counts: &Counts,
        contracts: &mut Vec<(String, Json)>,
        lang: ScorerLang,
    ) {
        fn name(value: &str) -> String {
            value
                .split('_')
                .filter(|p| !p.is_empty())
                .map(|p| p[..1].to_uppercase() + &p[1..])
                .collect()
        }
        fn annotation(kind: &Type, label: &str, contracts: &mut Vec<(String, Json)>, lang: ScorerLang) -> String {
            match kind {
                Type::String => return if lang == ScorerLang::Python { "str" } else { "string" }.into(),
                Type::Integer(..) => return if lang == ScorerLang::Python { "int" } else { "number" }.into(),
                Type::Real(..) | Type::Number => {
                    return if lang == ScorerLang::Python { "int | float" } else { "number" }.into();
                }
                Type::Bool => return if lang == ScorerLang::Python { "bool" } else { "boolean" }.into(),
                Type::Span(..) => return "Span".into(),
                // nothing is not worth a name
                Type::Null => return if lang == ScorerLang::Python { "None" } else { "null" }.into(),
                Type::Unknown | Type::Value => {
                    return if lang == ScorerLang::Python { "Any" } else { "unknown" }.into();
                }
                Type::Deferred(_) => {
                    return if lang == ScorerLang::Python { "Any" } else { "any" }.into();
                }
                // a value that may be absent is its type or null, so the type alone takes the name
                Type::Optional(inner) => {
                    let inner = annotation(inner, label, contracts, lang);
                    return match (inner.as_str(), lang) {
                        ("Any" | "any" | "unknown", _) => inner,
                        (_, ScorerLang::Python) => format!("{inner} | None"),
                        (_, ScorerLang::Typescript) => format!("{inner} | null"),
                    };
                }
                _ => {}
            }
            // a list of strings or numbers is written out, since a name for it says no more
            let item = match kind {
                Type::List(item) => Some((**item).clone()),
                Type::Array(items) => items.iter().cloned().map(one).reduce(join),
                _ => None,
            };
            if let Some(item @ (Type::String | Type::Bool | Type::Integer(..) | Type::Real(..) | Type::Number)) = item {
                let item = annotation(&item, label, contracts, lang);
                return if lang == ScorerLang::Python {
                    format!("list[{item}]")
                } else {
                    format!("Array<{item}>")
                };
            }
            let schema = type_schema(kind);
            if let Some((name, _)) = contracts.iter().find(|(_, existing)| existing == &schema) {
                return name.clone();
            }
            // a message is the same thing whichever step writes it, so it is named for what it is
            let message = (schema["properties"].as_object()).is_some_and(|fields| {
                fields.len() == 2
                    && ["role", "content"]
                        .iter()
                        .all(|key| fields.get(*key) == Some(&json!({"type":"string"})))
            });
            if let Some((name, _)) = contracts
                .iter()
                .find(|(_, existing)| existing["type"] == "array" && existing["items"] == schema)
            {
                return if message {
                    "ChatMessage".into()
                } else {
                    format!("{name}Item")
                };
            }
            let base = if message { "ChatMessage".into() } else { name(label) };
            let mut label = base.clone();
            let mut n = 2;
            while contracts.iter().any(|(name, _)| name == &label) {
                label = format!("{base}{n}");
                n += 1;
            }
            contracts.push((label.clone(), schema));
            label
        }
        // An object a helper builds has the shape its call gives it, which the helper cannot say
        // for itself. The name that takes the result says it.
        fn shaped(
            body: &mut [Statement],
            types: &HashMap<String, Type>,
            counts: &Counts,
            contracts: &mut Vec<(String, Json)>,
            lang: ScorerLang,
        ) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Call { function, .. },
                        annotation: found @ None,
                        ..
                    }) => {
                        if let Some(callee) = function.called()
                            && (counts.helpers.iter())
                                .any(|helper| helper.name == callee && helper.plain && helper.returns.is_some())
                            && let Some(kind @ Type::Object(_)) = types.get(name)
                        {
                            *found = Some(annotation(kind, name, contracts, lang));
                        }
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        shaped(body, types, counts, contracts, lang)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        shaped(then_body, types, counts, contracts, lang);
                        shaped(else_body, types, counts, contracts, lang);
                    }
                    _ => {}
                }
            }
        }
        for function in functions.iter_mut() {
            shaped(&mut function.body, types, counts, contracts, lang);
        }
        // TypeScript asks what a list that starts empty holds, so a list of objects is named
        fn started_empty(body: &[Statement], found: &mut Vec<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Array(items),
                        ..
                    }) if items.is_empty() => found.push(name.clone()),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        started_empty(body, found)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        started_empty(then_body, found);
                        started_empty(else_body, found);
                    }
                    _ => {}
                }
            }
        }
        if lang == ScorerLang::Typescript {
            let mut empty = Vec::new();
            for function in functions.iter() {
                started_empty(&function.body, &mut empty);
            }
            for name in empty {
                if let Some(kind @ Type::List(item)) = types.get(&name)
                    && matches!(**item, Type::Object(_))
                    && materialized(item)
                {
                    annotation(kind, &name, contracts, lang);
                }
            }
        }
        for function in functions {
            if function.exported {
                continue;
            }
            for parameter in &mut function.parameters {
                parameter.annotation = Some(if parameter.name == "context" {
                    "ExecutionContext".into()
                } else if let Some(kind) =
                    (handed.get(&(function.name.clone(), parameter.name.clone()))).or_else(|| types.get(&parameter.name))
                {
                    annotation(kind, &parameter.name, contracts, lang)
                } else {
                    parameter
                        .annotation
                        .clone()
                        .unwrap_or_else(|| if lang == ScorerLang::Python { "Any" } else { "any" }.into())
                });
            }
            if let Some(kind) = types.get(&format!("@{}", function.name)) {
                function.returns = Some(annotation(kind, &format!("{}_result", function.name), contracts, lang));
            }
        }
    }

    // TypeScript marks a float so that 3.0 is not taken for 3. A duration is read as seconds,
    // where the two are the same, so one written as a float and read only as a duration is a number.
    fn written_durations(functions: &mut [code::Function]) {
        fn seconds(value: &Expr, name: &str) -> bool {
            matches!(value, Expr::Call { function, args, keywords }
                if matches!(&**function, Expr::Op(Op::Duration))
                    && keywords.is_empty()
                    && matches!(args.as_slice(), [Expr::Name(n)] if n == name))
        }
        // how often a name is read, and how many of those reads are of a duration
        fn reads(body: &[Statement], name: &str, timed: &HashSet<(String, usize)>) -> (usize, usize) {
            let (mut all, mut durations) = (0, 0);
            code::rewrite(&mut body.to_vec(), &mut |value| match value {
                Expr::Name(n) if n == name => all += 1,
                value if seconds(value, name) => durations += 1,
                Expr::Call {
                    function,
                    args,
                    keywords,
                } if keywords.is_empty() => {
                    if let Some(callee) = function.called() {
                        durations += (args.iter().enumerate())
                            .filter(|(index, arg)| {
                                matches!(arg, Expr::Name(n) if n == name) && timed.contains(&(callee.to_owned(), *index))
                            })
                            .count();
                    }
                }
                _ => {}
            });
            (all, durations)
        }
        fn written(body: &mut [Statement], names: &HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, value, .. }) if names.contains(name) => {
                        if let Expr::Call { args, .. } = value {
                            *value = args[0].clone();
                        }
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        written(then_body, names);
                        written(else_body, names);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        written(body, names)
                    }
                    _ => {}
                }
            }
        }
        fn floats(body: &[Statement], found: &mut Vec<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Call { function, args, .. },
                        mutable: false,
                        ..
                    }) if matches!(&**function, Expr::Op(Op::Float)) && matches!(args.as_slice(), [Expr::Number(_)]) => {
                        found.push(name.clone());
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        floats(then_body, found);
                        floats(else_body, found);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        floats(body, found)
                    }
                    _ => {}
                }
            }
        }
        // the parameters a function reads only as a duration, itself or through a step it calls
        let mut timed = HashSet::new();
        loop {
            let before = timed.len();
            for function in functions.iter() {
                for (index, parameter) in function.parameters.iter().enumerate() {
                    let (all, durations) = reads(&function.body, &parameter.name, &timed);
                    if all > 0 && all == durations {
                        timed.insert((function.name.clone(), index));
                    }
                }
            }
            if timed.len() == before {
                break;
            }
        }
        for function in functions {
            let mut found = Vec::new();
            floats(&function.body, &mut found);
            let names: HashSet<String> = (found.into_iter())
                .filter(|name| {
                    let (all, durations) = reads(&function.body, name, &timed);
                    all > 0 && all == durations
                })
                .collect();
            written(&mut function.body, &names);
        }
    }

    // An object a step builds from calls of one helper and their sum is one call, where the helper
    // names a function that gives the object whole.
    // What one step reads of a step inside another is what that other step hands back, where it does:
    // the caller holds the result, so it reads the part by its key and asks the trace for nothing.
    fn read_from_results(functions: &mut [code::Function], lang: ScorerLang) {
        let (span, result) = match lang {
            ScorerLang::Python => ("_span", "_result"),
            ScorerLang::Typescript => ("Span", "Result"),
        };
        fn returned(body: &[Statement], keys: &mut Vec<String>) {
            for statement in body {
                match statement {
                    Statement::Return(Expr::Object(fields)) => keys.extend(fields.iter().map(|(key, _)| key.clone())),
                    Statement::TraceScope { body, .. } => returned(body, keys),
                    _ => {}
                }
            }
        }
        fn held(body: &[Statement], names: &mut HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => {
                        names.insert(name.clone());
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        held(body, names)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        held(then_body, names);
                        held(else_body, names);
                    }
                    _ => {}
                }
            }
        }
        fn plain(value: &Expr) -> &Expr {
            match value {
                Expr::Read { value, .. } | Expr::Required(value) => plain(value),
                value => value,
            }
        }
        // the key a read of a step under a span names, and the span it is under
        fn child(value: &Expr) -> Option<(&Expr, &str)> {
            match plain(value) {
                Expr::Call { function, args, .. } if matches!(&**function, Expr::Op(Op::Child)) => match args.as_slice() {
                    [scope, Expr::String(key)] => Some((scope, key)),
                    _ => None,
                },
                Expr::Index(children, key) => match (plain(children), plain(key)) {
                    (Expr::Member(scope, member), Expr::String(key)) if member == "children" => Some((scope, key)),
                    _ => None,
                },
                _ => None,
            }
        }
        let hands: HashMap<String, Vec<String>> = (functions.iter())
            .map(|function| {
                let mut keys = Vec::new();
                returned(&function.body, &mut keys);
                (function.name.clone(), keys)
            })
            .collect();
        for function in functions {
            let mut names = HashSet::new();
            held(&function.body, &mut names);
            code::rewrite(&mut function.body, &mut |value| {
                let Expr::Member(target, field) = &*value else { return };
                if field != "output" {
                    return;
                }
                let Some((outer, inner)) = child(target) else { return };
                let Some((root, outer)) = child(outer) else { return };
                if !matches!(plain(root), Expr::Name(_)) {
                    return;
                }
                let (Some(step), Some(part)) = (outer.strip_suffix(span), inner.strip_suffix(span)) else {
                    return;
                };
                let holds = format!("{step}{result}");
                if names.contains(&holds) && hands.get(step).is_some_and(|keys| keys.iter().any(|key| key == part)) {
                    *value = Expr::Name(holds).index(Expr::string(part));
                }
            });
        }
    }

    fn whole_objects(functions: &mut [code::Function], helpers: &[crate::mocking::Helper]) {
        fn gather(body: &mut Vec<Statement>, helper: &str, whole: &crate::mocking::Whole, mentioned: &dyn Fn(&str) -> usize) {
            for statement in body.iter_mut() {
                match statement {
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        gather(body, helper, whole, mentioned)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        gather(then_body, helper, whole, mentioned);
                        gather(else_body, helper, whole, mentioned);
                    }
                    _ => {}
                }
            }
            let count = whole.fields.len();
            let mut at = 0;
            while at + count < body.len() {
                // the counts stand one after another, each under a name of its own
                let counted: Option<Vec<(String, Expr)>> = (body[at..at + count].iter())
                    .map(|statement| match statement {
                        Statement::Variable(Variable::Declare {
                            name,
                            value:
                                Expr::Call {
                                    function,
                                    args,
                                    keywords,
                                },
                            ..
                        }) if matches!(&**function, Expr::Name(called) if called == helper)
                            && args.len() == 1
                            && keywords.is_empty() =>
                        {
                            Some((name.clone(), args[0].clone()))
                        }
                        _ => None,
                    })
                    .collect();
                let Some(counted) = counted else {
                    at += 1;
                    continue;
                };
                // each name is read by its field and by the sum, and by nothing else
                if counted.iter().any(|(name, _)| mentioned(name) != 2) {
                    at += 1;
                    continue;
                }
                let mut gathered = false;
                code::rewrite(&mut body[at + count..at + count + 1], &mut |value| {
                    let Expr::Object(fields) = value else { return };
                    let held = fields.len() == count + 1
                        && (whole.fields.iter().zip(&counted)).all(|(key, (name, _))| {
                            (fields.iter())
                                .any(|(field, value)| field == key && matches!(value, Expr::Name(read) if read == name))
                        });
                    let summed = fields.iter().any(|(field, value)| {
                        field == whole.total
                            && match value {
                                Expr::Call { function, args, .. } => {
                                    matches!(&**function, Expr::Op(Op::Arithmetic))
                                        && matches!(args.first(), Some(Expr::String(sign)) if sign == "+")
                                        && args.len() == count + 1
                                        && (args[1..].iter().zip(&counted))
                                            .all(|(arg, (name, _))| matches!(arg, Expr::Name(read) if read == name))
                                }
                                Expr::Binary {
                                    left,
                                    op: BinOp::Add,
                                    right,
                                } if count == 2 => {
                                    matches!(&**left, Expr::Name(read) if *read == counted[0].0)
                                        && matches!(&**right, Expr::Name(read) if *read == counted[1].0)
                                }
                                _ => false,
                            }
                    });
                    if held && summed {
                        *value = Expr::call(whole.name, counted.iter().map(|(_, arg)| arg.clone()).collect());
                        gathered = true;
                    }
                });
                if gathered {
                    body.drain(at..at + count);
                }
                at += 1;
            }
        }
        for helper in helpers {
            let Some(whole) = helper.whole else { continue };
            for function in functions.iter_mut() {
                let mut names: HashMap<String, usize> = HashMap::new();
                code::rewrite(&mut function.body.clone(), &mut |value| {
                    if let Expr::Name(name) = value {
                        *names.entry(name.clone()).or_default() += 1;
                    }
                });
                gather(&mut function.body, helper.name, &whole, &|name| {
                    names.get(name).copied().unwrap_or(0)
                });
            }
        }
    }
    // A step that hands nothing back returns nothing, and is called for what it does.
    fn silent_steps(functions: &mut [code::Function], lang: ScorerLang) {
        fn mentions(body: &[Statement], name: &str) -> usize {
            let mut count = 0;
            code::rewrite(&mut body.to_vec(), &mut |value| {
                if matches!(value, Expr::Name(n) if n == name) {
                    count += 1;
                }
            });
            count
        }
        fn calls(value: &Expr, name: &str) -> bool {
            matches!(value, Expr::Call { function, .. } if matches!(&**function, Expr::Name(n) if n == name))
        }
        // the calls made for what the step does, as a statement or under a name nothing reads
        fn statements(body: &[Statement], name: &str, read: &dyn Fn(&str) -> bool) -> usize {
            (body.iter())
                .map(|statement| match statement {
                    Statement::Evaluate(value) if calls(value, name) => 1,
                    Statement::Variable(Variable::Declare { name: held, value, .. }) if calls(value, name) && !read(held) => 1,
                    Statement::If {
                        then_body, else_body, ..
                    } => statements(then_body, name, read) + statements(else_body, name, read),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        statements(body, name, read)
                    }
                    _ => 0,
                })
                .sum()
        }
        fn run(body: &mut [Statement], name: &str, read: &dyn Fn(&str) -> bool) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name: held, value, .. }) if calls(value, name) && !read(held) => {
                        *statement = Statement::Evaluate(value.clone());
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        run(then_body, name, read);
                        run(else_body, name, read);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        run(body, name, read)
                    }
                    _ => {}
                }
            }
        }
        // whether every return hands back null, and there is one
        fn returns_nothing(body: &[Statement], found: &mut bool) -> bool {
            body.iter().all(|statement| match statement {
                Statement::Return(Expr::Null) => {
                    *found = true;
                    true
                }
                Statement::Return(_) => false,
                Statement::If {
                    then_body, else_body, ..
                } => returns_nothing(then_body, found) && returns_nothing(else_body, found),
                Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                    returns_nothing(body, found)
                }
                _ => true,
            })
        }
        fn drop_returns(body: &mut Vec<Statement>) {
            body.retain(|statement| !matches!(statement, Statement::Return(_)));
            for statement in body {
                match statement {
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        drop_returns(then_body);
                        drop_returns(else_body);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        drop_returns(body)
                    }
                    _ => {}
                }
            }
        }
        let nothing = if lang == ScorerLang::Python { "None" } else { "null" };
        let candidates: Vec<String> = (functions.iter())
            .filter(|function| {
                let mut found = false;
                !function.exported
                    && !function.name.starts_with('_')
                    && function.returns.as_deref() == Some(nothing)
                    // a return ends the function only where it is the last thing in it
                    && matches!(
                        function.body.last(),
                        Some(Statement::Return(Expr::Null)) | Some(Statement::TraceScope { .. })
                    )
                    && returns_nothing(&function.body, &mut found)
                    && found
            })
            .map(|function| function.name.clone())
            .collect();
        for name in candidates {
            let every = functions.iter().all(|function| {
                let read = |held: &str| mentions(&function.body, held) > 0;
                mentions(&function.body, &name) == statements(&function.body, &name, &read)
            });
            if !every {
                continue;
            }
            for function in functions.iter_mut() {
                let body = function.body.clone();
                let read = |held: &str| mentions(&body, held) > 0;
                run(&mut function.body, &name, &read);
                if function.name == name {
                    drop_returns(&mut function.body);
                    if lang == ScorerLang::Typescript {
                        function.returns = Some("void".into());
                    }
                }
            }
        }
    }

    // Pure deferred expressions can be ordinary functions. Keep memoization for
    // sampling and span reads, whose repeated evaluation would change behavior.
    fn arithmetic_steps(functions: &mut [code::Function], lang: ScorerLang) {
        fn expand(body: &mut Vec<Statement>, used: &mut HashSet<String>, lang: ScorerLang) {
            let mut output = Vec::new();
            for mut statement in std::mem::take(body) {
                match &mut statement {
                    Statement::Variable(Variable::Declare { value, .. } | Variable::Assign { value, .. }) => {
                        if let Expr::Call { function, args, .. } = value
                            && matches!(&**function,Expr::Name(n) if n=="checked_number")
                            && let [Expr::Binary { left, .. }] = args.as_mut_slice()
                            && let Expr::Call { function, args, .. } = &**left
                            && matches!(&**function,Expr::Name(n) if n=="checked_number")
                            && let [Expr::Binary { op, .. }] = args.as_slice()
                        {
                            let label = match op {
                                BinOp::Sub => "difference",
                                BinOp::Add => "sum",
                                BinOp::Mul => "product",
                                _ => "amount",
                            };
                            let name = allocate(label, "", lang, used);
                            output.push(Statement::Variable(Variable::constant(&name, (**left).clone())));
                            **left = Expr::Name(name);
                        }
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        expand(body, used, lang)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        expand(then_body, used, lang);
                        expand(else_body, used, lang);
                    }
                    _ => {}
                }
                output.push(statement);
            }
            *body = output;
        }
        for function in functions {
            let mut used: HashSet<_> = function.parameters.iter().map(|p| p.name.clone()).collect();
            code::rewrite(&mut function.body, &mut |e| {
                if let Expr::Name(name) = e {
                    used.insert(name.clone());
                }
            });
            expand(&mut function.body, &mut used, lang);
        }
    }

    fn aliases(functions: &mut [code::Function]) {
        fn simplify(
            body: &mut Vec<Statement>,
            inherited: &HashMap<String, Expr>,
            immutable: &HashSet<String>,
            uses: &HashMap<String, usize>,
        ) {
            let mut aliases = inherited.clone();
            let mut objects = HashMap::<String, Vec<(String, Expr)>>::new();
            let mut output = Vec::new();
            for mut statement in std::mem::take(body) {
                code::rewrite(std::slice::from_mut(&mut statement), &mut |value| {
                    if let Expr::Name(name) = value
                        && let Some(replacement) = aliases.get(name)
                    {
                        *value = replacement.clone();
                    }
                    if let Expr::Index(target, key) = value
                        && let (Expr::Name(name), Expr::String(key)) = (&**target, &**key)
                        && let Some(fields) = objects.get(name)
                        && let Some((_, field)) = fields.iter().find(|(name, _)| name == key)
                        && (matches!(field,Expr::Name(name) if immutable.contains(name))
                            || matches!(field, Expr::String(_) | Expr::Bool(_) | Expr::Number(_) | Expr::Null))
                    {
                        *value = field.clone();
                    }
                });
                if let Statement::Variable(Variable::Declare {
                    name,
                    value,
                    mutable: false,
                    ..
                }) = &statement
                {
                    if let Expr::Object(fields) = value {
                        objects.insert(name.clone(), fields.clone());
                    }
                    if !["request", "input", "span"].contains(&name.as_str())
                        && (matches!(value,Expr::Name(source) if immutable.contains(source))
                            || uses.get(name) == Some(&1) && matches!(value, Expr::String(_) | Expr::Bool(_) | Expr::Number(_)))
                    {
                        aliases.insert(name.clone(), value.clone());
                        continue;
                    }
                }
                match &mut statement {
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        simplify(body, &aliases, immutable, uses)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        simplify(then_body, &aliases, immutable, uses);
                        simplify(else_body, &aliases, immutable, uses);
                    }
                    _ => {}
                }
                output.push(statement);
            }
            *body = output;
        }
        for function in functions {
            let mut mutable = HashSet::new();
            fn collect(body: &[Statement], immutable: &mut HashSet<String>, mutable: &mut HashSet<String>) {
                for s in body {
                    match s {
                        Statement::Variable(Variable::Declare {
                            name,
                            mutable: is_mutable,
                            ..
                        }) => {
                            if *is_mutable {
                                mutable.insert(name.clone());
                            } else {
                                immutable.insert(name.clone());
                            }
                        }
                        Statement::Variable(Variable::Assign {
                            name: Expr::Name(name), ..
                        }) => {
                            mutable.insert(name.clone());
                        }
                        Statement::Repeat { body, .. }
                        | Statement::TraceScope { body, .. }
                        | Statement::ForRange { body, .. } => collect(body, immutable, mutable),
                        Statement::If {
                            then_body, else_body, ..
                        } => {
                            collect(then_body, immutable, mutable);
                            collect(else_body, immutable, mutable);
                        }
                        _ => {}
                    }
                }
            }
            let mut immutable: HashSet<_> = function.parameters.iter().map(|p| p.name.clone()).collect();
            collect(&function.body, &mut immutable, &mut mutable);
            immutable.retain(|name| !mutable.contains(name));
            let mut uses = HashMap::new();
            code::rewrite(&mut function.body, &mut |e| {
                if let Expr::Name(name) = e {
                    *uses.entry(name.clone()).or_insert(0) += 1;
                }
            });
            simplify(&mut function.body, &HashMap::new(), &immutable, &uses);
        }
    }

    // A result declared only to be declared again under another name is declared under that name.
    fn handed_over(body: &mut Vec<Statement>) {
        let mut at = 0;
        while at + 1 < body.len() {
            let pair = match (&body[at], &body[at + 1]) {
                (
                    Statement::Variable(Variable::Declare {
                        name: result,
                        value: Expr::Call { .. },
                        mutable: false,
                        ..
                    }),
                    Statement::Variable(Variable::Declare {
                        name: kept,
                        value: Expr::Name(read),
                        mutable: false,
                        ..
                    }),
                ) if read == result => Some((result.clone(), kept.clone())),
                _ => None,
            };
            if let Some((result, kept)) = pair {
                let mut read = 0;
                code::rewrite(&mut body[at + 2..].to_vec(), &mut |found| {
                    read += usize::from(matches!(found, Expr::Name(name) if *name == result));
                });
                if read == 0 {
                    if let Statement::Variable(Variable::Declare { name, .. }) = &mut body[at] {
                        *name = kept;
                    }
                    body.remove(at + 1);
                    continue;
                }
            }
            at += 1;
        }
        for statement in body {
            match statement {
                Statement::If {
                    then_body, else_body, ..
                } => {
                    handed_over(then_body);
                    handed_over(else_body);
                }
                Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                    handed_over(body)
                }
                _ => {}
            }
        }
    }

    // A result that is only handed on to another name is given to that name where the step runs.
    fn handed_on(functions: &mut [code::Function]) {
        // the result and the name it is handed to, when two statements are that
        fn pair<'s>(first: &'s Statement, second: &'s Statement) -> Option<(&'s str, &'s Expr)> {
            let Statement::Variable(Variable::Assign {
                name: Expr::Name(result),
                value: Expr::Call { .. },
            }) = first
            else {
                return None;
            };
            match second {
                Statement::Variable(Variable::Assign {
                    name: kept @ Expr::Name(_),
                    value: Expr::Name(read),
                }) if read == result => Some((result, kept)),
                _ => None,
            }
        }
        fn each(body: &mut Vec<Statement>, visit: &mut impl FnMut(&mut Vec<Statement>)) {
            visit(body);
            for statement in body {
                match statement {
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        each(then_body, visit);
                        each(else_body, visit);
                    }
                    Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                        each(body, visit)
                    }
                    _ => {}
                }
            }
        }
        for function in functions {
            let mut uses = HashMap::<String, usize>::new();
            code::rewrite(&mut function.body, &mut |value| {
                if let Expr::Name(name) = value {
                    *uses.entry(name.clone()).or_default() += 1;
                }
            });
            let mut handed = HashMap::<String, usize>::new();
            each(&mut function.body, &mut |body| {
                for both in body.windows(2) {
                    if let Some((result, _)) = pair(&both[0], &both[1]) {
                        *handed.entry(result.to_owned()).or_default() += 1;
                    }
                }
            });
            // a result read anywhere else keeps its name
            handed.retain(|result, pairs| uses.get(result) == Some(&(*pairs * 2)));
            if handed.is_empty() {
                continue;
            }
            each(&mut function.body, &mut |body| {
                let mut output = Vec::new();
                let mut pending = std::mem::take(body).into_iter().peekable();
                while let Some(statement) = pending.next() {
                    if matches!(&statement, Statement::Variable(Variable::Declare { name, .. }) if handed.contains_key(name)) {
                        continue;
                    }
                    let kept = (pending.peek())
                        .and_then(|next| pair(&statement, next))
                        .filter(|(result, _)| handed.contains_key(*result))
                        .map(|(_, kept)| kept.clone());
                    match (kept, statement) {
                        (Some(kept), Statement::Variable(Variable::Assign { value, .. })) => {
                            pending.next();
                            output.push(Statement::Variable(Variable::Assign { name: kept, value }));
                        }
                        (_, statement) => output.push(statement),
                    }
                }
                *body = output;
            });
        }
    }

    fn eager_values(functions: &mut [code::Function], types: &HashMap<String, Type>, counts: &Counts, lang: ScorerLang) {
        fn total(value: &Expr, env: &Environment, lang: ScorerLang) -> bool {
            match value {
                Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
                Expr::Name(name) => env
                    .names
                    .get(name)
                    .is_some_and(|t| !matches!(t, Type::Unknown | Type::Value | Type::Deferred(_))),
                Expr::Index(target, index) => {
                    total(target, env, lang)
                        && matches!((&expression((**target).clone(),env,lang).1, &**index), (Type::Object(fields),Expr::String(key)) if fields.contains_key(key))
                }
                Expr::Member(target, key) => {
                    total(target, env, lang)
                        && matches!(expression((**target).clone(),env,lang).1, Type::Object(fields) if fields.contains_key(key))
                }
                Expr::Binary { left, op, right } => {
                    matches!(
                        op,
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or
                    ) && total(left, env, lang)
                        && total(right, env, lang)
                }
                Expr::Unary { op: UnaryOp::Not, value } => total(value, env, lang),
                Expr::Template(items) => items.iter().all(|v| total(v, env, lang)),
                _ => false,
            }
        }
        fn visit(body: &mut Vec<Statement>, env: &Environment, lang: ScorerLang) {
            // a value whose first reader was itself deferred can be computed once that reader is
            while visit_once(body, env, lang) {}
            for statement in body {
                match statement {
                    Statement::Function(f) => visit(&mut f.body, env, lang),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        visit(body, env, lang)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        visit(then_body, env, lang);
                        visit(else_body, env, lang);
                    }
                    _ => {}
                }
            }
        }
        fn visit_once(body: &mut Vec<Statement>, env: &Environment, lang: ScorerLang) -> bool {
            let mut changed = false;
            let candidates: Vec<_> = body
                .iter()
                .filter_map(|s| {
                    if let Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Call { function, args, .. },
                        ..
                    }) = s
                        && matches!(&**function, Expr::Op(Op::Lazy))
                        && let [Expr::Lambda { parameters, value }] = args.as_slice()
                        && parameters.is_empty()
                    {
                        Some((name.clone(), (**value).clone()))
                    } else {
                        None
                    }
                })
                .collect();
            for (name, value) in candidates {
                let first = body.iter().position(|s| {
                    !matches!(s, Statement::Variable(Variable::Declare {name:n,..}) if n == &name)
                        && code::references(std::slice::from_ref(s)).contains(&Dependency::Variable(name.clone()))
                });
                let Some(mut first) = first else { continue };
                // A value that can fail is computed early only where its first reader always reads it.
                if !total(&value, env, lang) {
                    // a function that reads it does so when called, so the first statement that reads it decides
                    let reader = body.iter().position(|s| {
                        !matches!(s, Statement::Function(_))
                            && !matches!(s, Statement::Variable(Variable::Declare {name:n,..}) if n == &name)
                            && code::references(std::slice::from_ref(s)).contains(&Dependency::Variable(name.clone()))
                    });
                    let Some(reader) = reader else { continue };
                    first = reader;
                    let certain = match &body[first] {
                        Statement::Variable(Variable::Declare { value, .. }) | Statement::Evaluate(value) => {
                            let mut plain = true;
                            code::rewrite_expr(&mut value.clone(), &mut |found| {
                                plain &= !matches!(
                                    found,
                                    Expr::Conditional { .. }
                                        | Expr::Lambda { .. }
                                        | Expr::Map { .. }
                                        | Expr::Binary {
                                            op: BinOp::And | BinOp::Or,
                                            ..
                                        }
                                );
                            });
                            plain
                        }
                        _ => false,
                    };
                    // a function defined earlier may read the value, which matters only if it is called earlier
                    let mut readers = HashSet::from([name.clone()]);
                    loop {
                        let before = readers.len();
                        for statement in &body[..first] {
                            if let Statement::Function(function) = statement
                                && (code::references(std::slice::from_ref(statement)).iter())
                                    .any(|read| matches!(read, Dependency::Variable(read) if readers.contains(read)))
                            {
                                readers.insert(function.name.clone());
                            }
                        }
                        if readers.len() == before {
                            break;
                        }
                    }
                    let earlier = body[..first].iter().any(|statement| {
                        !matches!(statement, Statement::Function(_))
                            && !matches!(statement, Statement::Variable(Variable::Declare { name: declared, .. }) if *declared == name)
                            && (code::references(std::slice::from_ref(statement)).iter())
                                .any(|read| matches!(read, Dependency::Variable(read) if readers.contains(read)))
                    });
                    if !certain || earlier {
                        continue;
                    }
                }
                let dependencies = code::references(&[Statement::Return(value.clone())]);
                if body[first..].iter().any(|s| matches!(s,Statement::Variable(Variable::Declare {name,..}) if dependencies.contains(&Dependency::Variable(name.clone())))) {continue;}
                // Leave computations inside their existing lexical execution scope.
                if matches!(&body[first], Statement::Function(_)) {
                    continue;
                }
                body.insert(first, Statement::Variable(Variable::constant(&name, value)));
                body.retain(|s| !matches!(s,Statement::Variable(Variable::Declare {name:n,value:Expr::Call {function,..},..}) if n == &name && matches!(&**function,Expr::Op(Op::Lazy))));
                code::rewrite(body, &mut |e| {
                    if matches!(e,Expr::Call {function,args,keywords} if args.is_empty() && keywords.is_empty() && matches!(&**function,Expr::Name(n) if n==&name))
                    {
                        *e = Expr::Name(name.clone());
                    }
                });
                changed = true;
            }
            changed
        }
        let env = Environment {
            names: types.clone(),
            counts: counts.clone(),
            ..Environment::default()
        };
        for function in functions {
            visit(&mut function.body, &env, lang);
        }
    }

    // Whether a value is a deferred one, and what it computes when it is read.
    fn deferred(statement: &Statement) -> Option<(&str, &Expr)> {
        if let Statement::Variable(Variable::Declare {
            name,
            value: Expr::Call { function, args, .. },
            ..
        }) = statement
            && matches!(&**function, Expr::Op(Op::Lazy))
            && let [Expr::Lambda { parameters, value }] = args.as_slice()
            && parameters.is_empty()
        {
            Some((name.as_str(), &**value))
        } else {
            None
        }
    }

    // Every value still deferred is given a place. One that cannot raise, or that some statement is
    // sure to read, is computed once before the first statement that may read it. One that can raise
    // and is read on some paths only is computed inside the branch or the step that reads it, so
    // that a path that does not read it never raises for it. Where more than one path reads it, what
    // it draws is drawn once beside it and the rest is computed on each path. What is left deferred
    // can raise, is read on more than one path, and draws in a call that can itself raise.
    fn settle(
        functions: &mut [code::Function],
        types: &std::rc::Rc<std::cell::RefCell<HashMap<String, Type>>>,
        counts: &Counts,
        lang: ScorerLang,
    ) {
        type Steps = HashMap<String, code::Function>;
        // the steps defined anywhere below a body, by name
        fn steps(body: &[Statement], found: &mut Steps) {
            for statement in body {
                match statement {
                    Statement::Function(function) => {
                        found.insert(function.name.clone(), function.clone());
                        steps(&function.body, found);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        steps(body, found)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        steps(then_body, found);
                        steps(else_body, found);
                    }
                    _ => {}
                }
            }
        }
        fn reads(refs: &HashSet<Dependency>, name: &str) -> bool {
            refs.contains(&Dependency::Variable(name.to_owned()))
        }
        // whether running a step may read the value, itself or through a step it calls
        fn step_may(step: &str, name: &str, table: &Steps, seen: &mut HashSet<String>) -> bool {
            let Some(function) = table.get(step) else { return false };
            if !seen.insert(step.to_owned()) {
                return false;
            }
            let refs = code::references(&function.body);
            reads(&refs, name)
                || refs
                    .iter()
                    .any(|read| matches!(read, Dependency::Variable(called) if step_may(called, name, table, seen)))
        }
        // whether a statement may read the value when it runs. Defining a step reads nothing.
        fn may(statement: &Statement, name: &str, table: &Steps) -> bool {
            if matches!(statement, Statement::Function(_)) {
                return false;
            }
            let refs = code::references(std::slice::from_ref(statement));
            reads(&refs, name)
                || refs.iter().any(
                    |read| matches!(read, Dependency::Variable(called) if step_may(called, name, table, &mut HashSet::new())),
                )
        }
        // whether a nested body reads the value by itself: in a statement of its own, or through a step defined below it
        fn reads_below(body: &[Statement], name: &str) -> bool {
            let mut below = Steps::new();
            steps(body, &mut below);
            body.iter().any(|statement| may(statement, name, &below))
        }
        // The steps a nested body calls that read the value and are defined outside the body. The value
        // is computed in those steps, since the nested body has no place of its own for it.
        fn defined_above(body: &[Statement], name: &str, table: &Steps) -> Vec<String> {
            let mut below = Steps::new();
            steps(body, &mut below);
            let mut found = Vec::new();
            for statement in body.iter().filter(|statement| !matches!(statement, Statement::Function(_))) {
                let mut called: Vec<String> = (code::references(std::slice::from_ref(statement)).into_iter())
                    .filter_map(|read| match read {
                        Dependency::Variable(called) => Some(called),
                        _ => None,
                    })
                    .filter(|called| !below.contains_key(called) && !found.contains(called))
                    .filter(|called| step_may(called, name, table, &mut HashSet::new()))
                    .collect();
                called.sort();
                found.extend(called);
            }
            found
        }
        // whether evaluating an expression is sure to read the value
        fn sure_in(value: &Expr, name: &str, table: &Steps, seen: &mut HashSet<String>) -> bool {
            let mut sure = |value: &Expr| sure_in(value, name, table, seen);
            match value {
                Expr::Call {
                    function,
                    args,
                    keywords,
                } => {
                    if let Some(called) = function.called() {
                        if called == name && args.is_empty() {
                            return true;
                        }
                        // a value that waits is not read where it is declared
                        if function.as_op() == Some(Op::Lazy) {
                            return false;
                        }
                    }
                    if args.iter().chain(keywords.iter().map(|(_, value)| value)).any(&mut sure) {
                        return true;
                    }
                    match function.called() {
                        Some(called) => step_sure(called, name, table, seen),
                        None => sure(function),
                    }
                }
                Expr::New { args, .. } | Expr::Array(args) | Expr::Template(args) => args.iter().any(sure),
                Expr::Binary {
                    left,
                    op: BinOp::And | BinOp::Or,
                    ..
                } => sure(left),
                Expr::Binary { left, right, .. }
                | Expr::Index(left, right)
                | Expr::Identity(left, right)
                | Expr::Contains(left, right) => sure(left) || sure(right),
                Expr::Conditional { condition, yes, no } => sure(condition) || (sure(yes) && sure(no)),
                Expr::Unary { value, .. }
                | Expr::Member(value, _)
                | Expr::Spread(value)
                | Expr::Required(value)
                | Expr::Read { value, .. } => sure(value),
                Expr::Slice { value, start, end } => {
                    sure(value) || start.as_deref().is_some_and(&mut sure) || end.as_deref().is_some_and(&mut sure)
                }
                Expr::Object(fields) => fields.iter().any(|(_, value)| sure(value)),
                Expr::Map { iterable, .. } => sure(iterable),
                _ => false,
            }
        }
        fn step_sure(step: &str, name: &str, table: &Steps, seen: &mut HashSet<String>) -> bool {
            let Some(function) = table.get(step) else { return false };
            if !seen.insert(step.to_owned()) {
                return false;
            }
            let found = body_sure(&function.body, name, table, seen);
            seen.remove(step);
            found
        }
        // whether a statement leaves its body early on some path
        fn leaves(statement: &Statement) -> bool {
            match statement {
                Statement::Return(_) | Statement::Raise(_) => true,
                Statement::If {
                    then_body, else_body, ..
                } => then_body.iter().chain(else_body).any(leaves),
                Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                    body.iter().any(leaves)
                }
                _ => false,
            }
        }
        fn statement_sure(statement: &Statement, name: &str, table: &Steps, seen: &mut HashSet<String>) -> bool {
            match statement {
                Statement::Variable(Variable::Declare { value, .. })
                | Statement::Return(value)
                | Statement::Evaluate(value)
                | Statement::Raise(value) => sure_in(value, name, table, seen),
                Statement::Variable(Variable::Assign { name: target, value }) => {
                    sure_in(target, name, table, seen) || sure_in(value, name, table, seen)
                }
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                } => {
                    sure_in(condition, name, table, seen)
                        || (body_sure(then_body, name, table, seen) && body_sure(else_body, name, table, seen))
                }
                Statement::TraceScope { scope, body } => {
                    sure_in(scope, name, table, seen) || body_sure(body, name, table, seen)
                }
                Statement::Repeat { body, .. } => body_sure(body, name, table, seen),
                Statement::ForRange { count, .. } => sure_in(count, name, table, seen),
                Statement::Function(_) => false,
            }
        }
        // whether running a body is sure to read the value before it can leave
        fn body_sure(body: &[Statement], name: &str, table: &Steps, seen: &mut HashSet<String>) -> bool {
            for statement in body {
                if statement_sure(statement, name, table, seen) {
                    return true;
                }
                if leaves(statement) {
                    return false;
                }
            }
            false
        }
        // whether computing a value twice gives the same value twice, which a draw from the run's
        // random stream does not. A helper says whether its own call draws from it.
        fn replays(value: &Expr, counts: &Counts) -> bool {
            let source = |value: &Expr| {
                matches!(value, Expr::Name(name) if name == "random_source" || name == "randomSource")
                    || matches!(value, Expr::Member(target, field) if field == "random" && matches!(&**target, Expr::Name(name) if name == "context"))
            };
            let mut replays = true;
            code::rewrite_expr(&mut value.clone(), &mut |found| {
                let Expr::Call { function, args, .. } = found else { return };
                let draws = match &**function {
                    // an operation draws when it is handed the random source
                    Expr::Op(_) => args.iter().any(&source),
                    Expr::Name(name) => match counts.called(name, args) {
                        Some((helper, given)) => match helper.draws {
                            Some(draws) => {
                                let facts: Vec<_> = given.iter().map(|value| fact(value, &Type::Unknown)).collect();
                                draws(&facts)
                            }
                            None => helper.random,
                        },
                        None => args.iter().any(&source),
                    },
                    // the context draws for the agent
                    Expr::Member(target, _) => matches!(&**target, Expr::Name(name) if name == "context"),
                    _ => false,
                };
                replays &= !draws;
            });
            replays
        }
        // The parts of a value that draw and cannot raise, each replaced by a name. What is left
        // computes the same however often it runs, once the parts are drawn under those names.
        fn drawn(
            value: &mut Expr,
            env: &Environment,
            counts: &Counts,
            lang: ScorerLang,
            name: &mut dyn FnMut() -> String,
            parts: &mut Vec<(String, Expr)>,
        ) {
            if replays(value, counts) {
                return;
            }
            if infallible(value, env, lang) {
                let part = name();
                parts.push((part.clone(), std::mem::replace(value, Expr::Name(part))));
                return;
            }
            let mut each = |value: &mut Expr| drawn(value, env, counts, lang, name, parts);
            match value {
                Expr::Call { args, keywords, .. } => {
                    args.iter_mut().for_each(&mut each);
                    keywords.iter_mut().for_each(|(_, value)| each(value));
                }
                Expr::Array(items) | Expr::Template(items) => items.iter_mut().for_each(each),
                Expr::Object(fields) => fields.iter_mut().for_each(|(_, value)| each(value)),
                Expr::Binary { left, right, .. } | Expr::Index(left, right) => {
                    each(left);
                    each(right);
                }
                Expr::Conditional { condition, yes, no } => {
                    each(condition);
                    each(yes);
                    each(no);
                }
                Expr::Unary { value, .. } | Expr::Member(value, _) | Expr::Spread(value) | Expr::Required(value) => each(value),
                // what runs once for each item draws once for each item
                _ => {}
            }
        }
        // how often a step is mentioned below a body
        fn mentions(body: &[Statement], step: &str) -> usize {
            let mut count = 0;
            code::rewrite(&mut body.to_vec(), &mut |value| {
                if matches!(value, Expr::Name(name) if name == step) {
                    count += 1;
                }
            });
            count
        }
        // runs something on the body of a step defined below a body
        fn in_step(body: &mut [Statement], step: &str, run: &mut dyn FnMut(&mut Vec<Statement>)) -> bool {
            body.iter_mut().any(|statement| match statement {
                Statement::Function(function) if function.name == step => {
                    run(&mut function.body);
                    true
                }
                Statement::Function(function) => in_step(&mut function.body, step, run),
                Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                    in_step(body, step, run)
                }
                Statement::If {
                    then_body, else_body, ..
                } => in_step(then_body, step, run) || in_step(else_body, step, run),
                _ => false,
            })
        }
        // the steps an expression calls that may read the value, and how often it reads the value itself
        fn readers(value: &Expr, name: &str, table: &Steps, called: &mut Vec<String>) -> usize {
            let mut direct = 0;
            code::rewrite_expr(&mut value.clone(), &mut |found| match found {
                Expr::Call { function, args, .. }
                    if args.is_empty() && matches!(&**function, Expr::Name(read) if read == name) =>
                {
                    direct += 1;
                }
                Expr::Name(step) if step_may(step, name, table, &mut HashSet::new()) && !called.contains(step) => {
                    called.push(step.clone());
                }
                _ => {}
            });
            direct
        }
        struct Pass<'a> {
            types: &'a std::rc::Rc<std::cell::RefCell<HashMap<String, Type>>>,
            counts: &'a Counts,
            lang: ScorerLang,
            // every value still deferred, for how sure the ones that read it are
            waiting: HashMap<String, Expr>,
        }
        impl Pass<'_> {
            fn env(&self) -> Environment {
                Environment {
                    names: self.types.borrow().clone(),
                    counts: self.counts.clone(),
                    pending: self.waiting.clone(),
                    ..Environment::default()
                }
            }
            fn body(&mut self, body: &mut Vec<Statement>) {
                for statement in body.iter_mut() {
                    match statement {
                        Statement::Function(function) => self.body(&mut function.body),
                        Statement::Repeat { body, .. }
                        | Statement::TraceScope { body, .. }
                        | Statement::ForRange { body, .. } => self.body(body),
                        Statement::If {
                            then_body, else_body, ..
                        } => {
                            self.body(then_body);
                            self.body(else_body);
                        }
                        _ => {}
                    }
                }
                let mut kept = HashSet::new();
                loop {
                    // a value another deferred value reads is placed after that one, which is then a statement that reads it
                    let waiting: Vec<(String, Expr)> = (body.iter())
                        .filter_map(deferred)
                        .filter(|(name, _)| !kept.contains(*name))
                        .map(|(name, value)| (name.to_owned(), value.clone()))
                        .collect();
                    let next = waiting.iter().find(|(name, _)| {
                        !waiting
                            .iter()
                            .any(|(other, value)| other != name && reads(&value.references(), name))
                    });
                    let Some((name, value)) = next.cloned() else { break };
                    if !self.place(body, &name, value) {
                        kept.insert(name);
                    }
                }
                // a value left deferred is declared before anything that may read it
                let (deferred, rest): (Vec<_>, Vec<_>) = std::mem::take(body)
                    .into_iter()
                    .partition(|statement| deferred(statement).is_some());
                if !deferred.is_empty() {
                    let after = rest
                        .iter()
                        .position(|statement| {
                            !matches!(
                                statement,
                                Statement::Variable(Variable::Declare {
                                    value: Expr::New { .. },
                                    ..
                                })
                            )
                        })
                        .unwrap_or(rest.len());
                    let mut rest = rest;
                    let tail = rest.split_off(after);
                    rest.extend(deferred);
                    rest.extend(tail);
                    *body = rest;
                } else {
                    *body = rest;
                }
            }
            // gives one deferred value its place, or says that it has none
            fn place(&mut self, body: &mut Vec<Statement>, name: &str, value: Expr) -> bool {
                let mut table = Steps::new();
                steps(body, &mut table);
                let own = |statement: &Statement| deferred(statement).is_some_and(|(found, _)| found == name);
                let Some(declared) = body.iter().position(own) else {
                    return false;
                };
                let first = body
                    .iter()
                    .position(|statement| !own(statement) && may(statement, name, &table));
                // nothing reads it, so it is never computed
                let Some(first) = first else {
                    body.remove(declared);
                    self.waiting.remove(name);
                    return true;
                };
                let env = self.env();
                let read_for_sure = body_sure(&body[first..], name, &table, &mut HashSet::new());
                // a choice keeps the name it assigns directly above it
                let first = match (&body[first], first.checked_sub(1).map(|above| &body[above])) {
                    (
                        Statement::If { .. },
                        Some(Statement::Variable(Variable::Declare {
                            value: Expr::Null,
                            mutable: true,
                            ..
                        })),
                    ) => first - 1,
                    _ => first,
                };
                if read_for_sure || infallible(&value, &env, self.lang) {
                    // what it reads has to be there already
                    let needs = value.references();
                    let late = body[first..].iter().any(|statement| {
                        matches!(statement, Statement::Variable(Variable::Declare { name: found, .. })
                            if deferred(statement).is_none() && reads(&needs, found))
                    });
                    if late {
                        return false;
                    }
                    let (value, kind) = expression(value, &env, self.lang);
                    body.remove(declared);
                    let at = if declared < first { first - 1 } else { first };
                    body.insert(at, Statement::Variable(Variable::constant(name, value)));
                    self.taken(body, name, kind);
                    return true;
                }
                // it can raise and no statement here is sure to read it, so it goes where it is read

                let same = replays(&value, self.counts);
                if !same {
                    // what it draws is drawn here, once, and the rest is computed where it is read
                    let mut parts = Vec::new();
                    let mut used: HashSet<String> = self.types.borrow().keys().cloned().collect();
                    let mut part = || allocate(name, "draw", self.lang, &mut used);
                    let mut rest = value.clone();
                    drawn(&mut rest, &env, self.counts, self.lang, &mut part, &mut parts);
                    if !parts.is_empty() && replays(&rest, self.counts) {
                        for (offset, (part, drawn)) in parts.into_iter().enumerate() {
                            let (drawn, kind) = expression(drawn, &env, self.lang);
                            self.types.borrow_mut().insert(part.clone(), normalized(&kind));
                            body.insert(declared + offset, Statement::Variable(Variable::constant(part, drawn)));
                        }
                        let declared = body.iter().position(own).unwrap();
                        if let Statement::Variable(Variable::Declare { value: held, .. }) = &mut body[declared] {
                            *held = rest.clone().lazy();
                        }
                        self.waiting.insert(name.to_owned(), rest);
                        // the value is placed again, now that it computes the same wherever it is read
                        return self.place(body, name, self.waiting[name].clone());
                    }
                }
                let declaration = body[declared].clone();
                let mut places = 0;
                let mut into = Vec::new();
                for (index, statement) in body.iter().enumerate() {
                    if index == declared || !may(statement, name, &table) {
                        continue;
                    }
                    places += 1;
                    let mut called = Vec::new();
                    let direct = match statement {
                        Statement::Variable(Variable::Declare { value, .. })
                        | Statement::Return(value)
                        | Statement::Evaluate(value)
                        | Statement::Raise(value) => readers(value, name, &table, &mut called),
                        Statement::Variable(Variable::Assign { name: target, value }) => {
                            readers(target, name, &table, &mut called) + readers(value, name, &table, &mut called)
                        }
                        Statement::If { condition, .. } => readers(condition, name, &table, &mut called),
                        Statement::TraceScope { scope, .. } => readers(scope, name, &table, &mut called),
                        // a loop may run its body many times
                        Statement::Repeat { condition: count, .. } | Statement::ForRange { count, .. } => {
                            if !same {
                                return false;
                            }
                            readers(count, name, &table, &mut called)
                        }
                        _ => 0,
                    };
                    // a value read in the middle of an expression is written out there, once
                    if direct > 1 && !same {
                        return false;
                    }
                    for step in called {
                        // a step that runs more than once would compute it more than once
                        if !same && (mentions(body, &step) != 1 || into.contains(&step)) {
                            return false;
                        }
                        if !into.contains(&step) {
                            into.push(step);
                        }
                    }
                }
                if places + into.len().saturating_sub(1) > 1 && !same {
                    return false;
                }
                let read = |found: &mut Expr| {
                    if matches!(found, Expr::Call { function, args, .. }
                        if args.is_empty() && matches!(&**function, Expr::Name(read) if read == name))
                    {
                        *found = value.clone();
                    }
                };
                for (index, statement) in body.iter_mut().enumerate() {
                    if index == declared || matches!(statement, Statement::Function(_)) {
                        continue;
                    }
                    let mut read = read;
                    match statement {
                        Statement::Variable(Variable::Declare { value, .. })
                        | Statement::Return(value)
                        | Statement::Evaluate(value)
                        | Statement::Raise(value) => code::rewrite_expr(value, &mut read),
                        Statement::Variable(Variable::Assign { name: target, value }) => {
                            code::rewrite_expr(target, &mut read);
                            code::rewrite_expr(value, &mut read);
                        }
                        Statement::If {
                            condition,
                            then_body,
                            else_body,
                        } => {
                            code::rewrite_expr(condition, &mut read);
                            for branch in [then_body, else_body] {
                                for step in defined_above(branch, name, &table) {
                                    if !into.contains(&step) {
                                        into.push(step);
                                    }
                                }
                                if reads_below(branch, name) {
                                    branch.insert(0, declaration.clone());
                                    self.body(branch);
                                }
                            }
                        }
                        Statement::TraceScope { scope, body } => {
                            code::rewrite_expr(scope, &mut read);
                            for step in defined_above(body, name, &table) {
                                if !into.contains(&step) {
                                    into.push(step);
                                }
                            }
                            if reads_below(body, name) {
                                body.insert(0, declaration.clone());
                                self.body(body);
                            }
                        }
                        Statement::Repeat { condition: count, body } | Statement::ForRange { count, body, .. } => {
                            code::rewrite_expr(count, &mut read);
                            for step in defined_above(body, name, &table) {
                                if !into.contains(&step) {
                                    into.push(step);
                                }
                            }
                            if reads_below(body, name) {
                                body.insert(0, declaration.clone());
                                self.body(body);
                            }
                        }
                        _ => {}
                    }
                }
                body.remove(declared);
                for step in into {
                    in_step(body, &step, &mut |inner| {
                        inner.insert(0, declaration.clone());
                        self.body(inner);
                    });
                }
                true
            }
            // a value that is now computed where it is declared is read by name, and typed as what it is
            fn taken(&mut self, body: &mut [Statement], name: &str, kind: Type) {
                code::rewrite(body, &mut |found| {
                    if matches!(found, Expr::Call { function, args, keywords }
                        if args.is_empty() && keywords.is_empty() && matches!(&**function, Expr::Name(read) if read == name))
                    {
                        *found = Expr::Name(name.to_owned());
                    }
                });
                self.waiting.remove(name);
                self.types.borrow_mut().insert(name.to_owned(), normalized(&kind));
            }
        }
        fn collect(body: &[Statement], waiting: &mut HashMap<String, Expr>, declared: &mut HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => match deferred(statement) {
                        Some((name, value)) => {
                            waiting.insert(name.to_owned(), value.clone());
                        }
                        None => {
                            declared.insert(name.clone());
                        }
                    },
                    Statement::Function(function) => collect(&function.body, waiting, declared),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        collect(body, waiting, declared)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        collect(then_body, waiting, declared);
                        collect(else_body, waiting, declared);
                    }
                    _ => {}
                }
            }
        }
        let mut waiting = HashMap::new();
        let mut declared = HashSet::new();
        for function in functions.iter() {
            collect(&function.body, &mut waiting, &mut declared);
        }
        // a value an earlier pass already computes where it is declared has the type of what it computes
        for name in declared.iter().filter(|name| !waiting.contains_key(*name)) {
            let mut types = types.borrow_mut();
            if let Some(Type::Deferred(kind)) = types.get(name).cloned() {
                types.insert(name.clone(), normalized(&kind));
            }
        }
        let mut pass = Pass {
            types,
            counts,
            lang,
            waiting,
        };
        for function in functions.iter_mut() {
            pass.body(&mut function.body);
        }
    }

    fn request_parameters(functions: &mut [code::Function], lang: ScorerLang) {
        let mut projections = HashMap::new();
        for function in functions.iter_mut() {
            // A handler owns a single request; collection slicing belongs to its caller.
            for statement in &mut function.body {
                let Statement::TraceScope { body, .. } = statement else {
                    continue;
                };
                let Some(Statement::Variable(Variable::Declare {
                    name,
                    value: Expr::Call {
                        function: index, args, ..
                    },
                    ..
                })) = body.first()
                else {
                    continue;
                };
                if !matches!(&**index, Expr::Op(Op::Index)) || args.len() != 2 {
                    continue;
                }
                let Expr::Call {
                    function: slice,
                    args: bounds,
                    ..
                } = &args[0]
                else {
                    continue;
                };
                if !matches!(&**slice, Expr::Op(Op::Slice)) || bounds.len() != 3 || !matches!(bounds[1], Expr::Null) {
                    continue;
                }
                let (Expr::Name(index_name), Expr::Name(count_name)) = (&args[1], &bounds[2]) else {
                    continue;
                };
                let index_stem = index_name.strip_suffix("_index").or_else(|| index_name.strip_suffix("Index"));
                let count_stem = count_name.strip_suffix("_count").or_else(|| count_name.strip_suffix("Count"));
                if index_stem.is_none() || index_stem != count_stem {
                    continue;
                }
                let name = name.clone();
                let projection = Expr::op(Op::Index, vec![bounds[0].clone(), args[1].clone()]);
                let reads = code::references(&body[1..]);
                let consumed = code::references(&body[..1]);
                let removed: Vec<_> = function
                    .parameters
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        consumed.contains(&Dependency::Variable(p.name.clone()))
                            && !reads.contains(&Dependency::Variable(p.name.clone()))
                    })
                    .map(|(i, _)| i)
                    .collect();
                if removed.is_empty() {
                    continue;
                }
                let old = function.parameters.clone();
                function.parameters = old
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !removed.contains(i))
                    .map(|(_, p)| p.clone())
                    .collect();
                let request_type = old.iter().find_map(|p| {
                    if let Expr::Name(n) = &bounds[0]
                        && n == &p.name
                    {
                        // a list written out names its item, a named one has a name for it
                        p.annotation.as_ref().map(|a| {
                            let written = (a.strip_prefix("Array<").and_then(|a| a.strip_suffix('>')))
                                .or_else(|| a.strip_prefix("list[").and_then(|a| a.strip_suffix(']')));
                            written.map(str::to_owned).unwrap_or_else(|| format!("{a}Item"))
                        })
                    } else {
                        None
                    }
                });
                let mut parameter = code::Parameter::new(&name);
                parameter.annotation = request_type.or_else(|| (lang == ScorerLang::Typescript).then(|| "any".into()));
                function.parameters.insert(0, parameter);
                body.remove(0);
                projections.insert(function.name.clone(), (old, removed, projection));
                break;
            }
        }
        for function in functions {
            code::rewrite(&mut function.body, &mut |e| {
                if let Expr::Call { function, args, .. } = e
                    && let Some(name) = function.called()
                    && let Some((old, removed, projection)) = projections.get(name)
                {
                    let bindings: HashMap<_, _> = old
                        .iter()
                        .zip(args.iter())
                        .map(|(p, a)| (p.name.clone(), a.clone()))
                        .collect();
                    let mut projection = projection.clone();
                    code::rewrite_expr(&mut projection, &mut |e| {
                        if let Expr::Name(n) = e
                            && let Some(v) = bindings.get(n)
                        {
                            *e = v.clone();
                        }
                    });
                    *args = args
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| !removed.contains(i))
                        .map(|(_, a)| a.clone())
                        .collect();
                    args.insert(0, projection);
                }
            });
        }
    }

    fn pure_functions(functions: &mut [code::Function]) {
        // `known` are the helpers already found pure, which another pure helper may call
        fn convert(body: &mut [Statement], known: &mut HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Call { function, args, .. },
                        ..
                    }) if matches!(&**function, Expr::Op(Op::Lazy)) => {
                        if let [Expr::Lambda { parameters, value }] = args.as_slice()
                            && parameters.is_empty()
                        {
                            let mut pure = true;
                            code::rewrite_expr(&mut (**value).clone(), &mut |e| match e {
                                Expr::Call { function, .. }
                                    if !match &**function {
                                        Expr::Op(op) => matches!(
                                            op,
                                            Op::Num
                                                | Op::Index
                                                | Op::Equal
                                                | Op::Boolean
                                                | Op::Len
                                                | Op::Text
                                                | Op::Trim
                                                | Op::Float
                                                | Op::Value
                                        ),
                                        Expr::Name(n) => {
                                            known.contains(n) || ["checked_number", "remainder", "divide"].contains(&n.as_str())
                                        }
                                        _ => false,
                                    } =>
                                {
                                    pure = false
                                }
                                Expr::Member(_, field)
                                    if ["fields", "children", "output", "input"].contains(&field.as_str()) =>
                                {
                                    pure = false
                                }
                                Expr::Read { .. } | Expr::New { .. } => pure = false,
                                _ => {}
                            });
                            if pure {
                                known.insert(name.clone());
                                let mut f = code::Function::new(name.clone(), vec![]);
                                f.body.push(Statement::Return((**value).clone()));
                                *statement = Statement::Function(f);
                            }
                        }
                    }
                    Statement::Function(f) => convert(&mut f.body, &mut known.clone()),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        convert(body, known)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        convert(then_body, &mut known.clone());
                        convert(else_body, &mut known.clone());
                    }
                    _ => {}
                }
            }
        }
        for function in functions {
            convert(&mut function.body, &mut HashSet::new());
        }
    }

    fn idioms(functions: &mut Vec<code::Function>, lang: ScorerLang) {
        fn literal(value: &Expr) -> bool {
            match value {
                Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
                Expr::Array(items) => items.iter().all(literal),
                Expr::Object(fields) => fields.iter().all(|(_, value)| literal(value)),
                _ => false,
            }
        }
        // Structural functions that just forward one result are not application boundaries.
        let wrappers: HashMap<_, _> = functions
            .iter()
            .filter_map(|f| {
                if let [
                    Statement::Variable(Variable::Declare {
                        name, value: Expr::Null, ..
                    }),
                    Statement::Variable(Variable::Assign {
                        name: Expr::Name(target),
                        value,
                    }),
                    Statement::Return(Expr::Name(result)),
                ] = f.body.as_slice()
                    && name == target
                    && name == result
                {
                    Some((f.name.clone(), (f.parameters.clone(), value.clone())))
                } else {
                    None
                }
            })
            .collect();
        let mut traverses = false;
        for function in functions.iter_mut() {
            code::rewrite(&mut function.body, &mut |e| {
                if matches!(e, Expr::Member(_, member) if member == "children")
                    || matches!(e, Expr::Call { function, .. } if matches!(&**function, Expr::Op(Op::Child)))
                {
                    traverses = true;
                }
            });
        }
        for function in functions.iter_mut() {
            code::rewrite(&mut function.body, &mut |value| {
                if let Expr::Call { function, args, .. } = value
                    && let Some(name) = function.called()
                    && let op = function.as_op()
                {
                    if let Some((parameters, body)) = wrappers.get(name) {
                        let bindings: HashMap<_, _> = parameters
                            .iter()
                            .zip(args.iter())
                            .map(|(p, a)| (p.name.clone(), a.clone()))
                            .collect();
                        // Duplicating or dropping effectful arguments is not safe.
                        if args.iter().all(|a| matches!(a, Expr::Name(_) | Expr::Number(_))) {
                            let mut body = body.clone();
                            code::rewrite_expr(&mut body, &mut |e| {
                                if let Expr::Name(n) = e
                                    && let Some(v) = bindings.get(n)
                                {
                                    *e = v.clone();
                                }
                            });
                            *value = body;
                            return;
                        }
                    }
                    if op == Some(Op::Float)
                        && let [Expr::Number(number)] = args.as_slice()
                        && (lang == ScorerLang::Python || number.parse::<f64>().is_ok_and(|v| v.fract() != 0.0))
                    {
                        *value = Expr::number(number);
                        return;
                    }
                    if op == Some(Op::Duration)
                        && let [Expr::Number(number)] = args.as_slice()
                        && number.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0)
                    {
                        *value = args[0].clone();
                        return;
                    }
                    if op == Some(Op::Select)
                        && let [
                            Expr::Call {
                                function: pick,
                                args: choice,
                                ..
                            },
                            Expr::Array(options),
                        ] = args.as_slice()
                        && matches!(&**pick, Expr::Member(_,method) if method == "pick")
                        && choice.len() == 1
                    {
                        let options: Option<Vec<_>> = options
                            .iter()
                            .map(|o| {
                                if let Expr::Call { function, args, .. } = o
                                    && matches!(&**function, Expr::Op(Op::Lazy))
                                    && let [Expr::Lambda { value, .. }] = args.as_slice()
                                    && literal(value)
                                {
                                    Some((**value).clone())
                                } else {
                                    None
                                }
                            })
                            .collect();
                        if let Some(options) = options {
                            *value = Expr::call(Expr::from("context").member("choose"), vec![Expr::Array(options)]);
                            return;
                        }
                    }
                    if op == Some(Op::Weighted)
                        && let [weights, Expr::Array(options), random] = args.as_slice()
                        && matches!(random, Expr::Member(target, field) if field == "random" && matches!(&**target, Expr::Name(n) if n == "context"))
                    {
                        let options: Option<Vec<_>> = options
                            .iter()
                            .map(|o| {
                                if let Expr::Call { function, args, .. } = o
                                    && matches!(&**function, Expr::Op(Op::Lazy))
                                    && let [Expr::Lambda { value, .. }] = args.as_slice()
                                    && literal(value)
                                {
                                    Some((**value).clone())
                                } else {
                                    None
                                }
                            })
                            .collect();
                        if let Some(options) = options {
                            *value = Expr::call(
                                Expr::from("context").member(if lang == ScorerLang::Python {
                                    "weighted_choice"
                                } else {
                                    "weightedChoice"
                                }),
                                vec![Expr::Array(options), weights.clone()],
                            );
                            return;
                        }
                    }
                    // a path that is either certain or impossible needs no draw
                    if op == Some(Op::Chance)
                        && let Some(Expr::Conditional { condition, yes, no }) = args.first()
                        && matches!(&**yes, Expr::Number(n) if n == "1")
                        && matches!(&**no, Expr::Number(n) if n == "0")
                    {
                        *value = (**condition).clone();
                        return;
                    }
                    let method = match op {
                        Some(Op::Pick) => Some("pick"),
                        Some(Op::Chance) => Some("chance"),
                        Some(Op::RandomText) => Some(if lang == ScorerLang::Python {
                            "random_text"
                        } else {
                            "randomText"
                        }),
                        Some(Op::Sample) => Some("sample"),
                        _ => None,
                    };
                    if let Some(method) = method
                        && matches!(args.last(), Some(Expr::Member(target, field)) if field == "random" && matches!(&**target, Expr::Name(n) if n == "context"))
                    {
                        args.pop();
                        let method = if op == Some(Op::RandomText)
                            && matches!(args.first(), Some(Expr::String(alphabet)) if alphabet == ALPHANUMERIC)
                        {
                            args.remove(0);
                            "alphanumeric"
                        } else {
                            method
                        };
                        **function = Expr::from("context").member(method);
                    }
                }
            });
            code::rewrite(&mut function.body, &mut |e| {
                if let Expr::Call {
                    function,
                    args,
                    keywords,
                } = e
                    && matches!(&**function, Expr::Member(_, method) if method == "log")
                {
                    let unwrap = |value: &mut Expr| {
                        if let Expr::Call { function, args, .. } = value
                            && matches!(&**function, Expr::Op(Op::Value))
                            && args.len() == 1
                        {
                            *value = args[0].clone();
                        }
                    };
                    for (_, value) in keywords {
                        unwrap(value);
                    }
                    for arg in args {
                        if let Expr::Object(fields) = arg {
                            for (_, value) in fields {
                                unwrap(value);
                            }
                        }
                    }
                }
            });
            // No internal frame keys are needed once data dependencies are plain values.
            if !traverses {
                code::rewrite(&mut function.body, &mut |e| {
                    if let Expr::Call { function, args, .. } = e
                        && matches!(&**function, Expr::Member(target, method) if method == "trace" && matches!(&**target, Expr::Name(n) if n == "context"))
                    {
                        args.truncate(2);
                    }
                });
            }
        }
        let references: HashSet<_> = functions.iter().flat_map(|f| code::references(&f.body)).collect();
        functions.retain(|f| !wrappers.contains_key(&f.name) || references.contains(&Dependency::Variable(f.name.clone())));
    }

    fn native_locals(
        functions: &mut [code::Function],
        types: &HashMap<String, Type>,
        contracts: &[(String, Json)],
        counts: &Counts,
        lang: ScorerLang,
    ) {
        fn infer(body: &[Statement], env: &mut Environment, lang: ScorerLang) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, value, .. }) => {
                        let kind = expression(value.clone(), env, lang).1;
                        if !matches!(kind, Type::Unknown)
                            && !matches!(&kind,Type::Array(items) if items.is_empty() && env.names.contains_key(name))
                        {
                            env.names.insert(name.clone(), kind);
                        }
                    }
                    Statement::Variable(Variable::Assign {
                        name: Expr::Name(name),
                        value,
                    }) => {
                        let kind = expression(value.clone(), env, lang).1;
                        let previous = env.names.get(name).cloned().unwrap_or(Type::Null);
                        env.names.insert(
                            name.clone(),
                            if matches!(previous, Type::Null) {
                                kind
                            } else {
                                join(previous, kind)
                            },
                        );
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        infer(body, env, lang)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        infer(then_body, env, lang);
                        infer(else_body, env, lang);
                    }
                    _ => {}
                }
            }
        }
        fn apply(
            body: &mut [Statement],
            env: &Environment,
            contracts: &[(String, Json)],
            handed: &HashMap<String, String>,
            lang: ScorerLang,
        ) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Null,
                        annotation,
                        ..
                    }) => {
                        let kind = env.names.get(name).unwrap_or(&Type::Unknown);
                        let kind = if let Type::Optional(inner) = kind { &**inner } else { kind };
                        let scalar = match kind {
                            Type::String => Some(if lang == ScorerLang::Python { "str" } else { "string" }),
                            Type::Number | Type::Real(..) | Type::Integer(..) => {
                                Some(if lang == ScorerLang::Python { "int | float" } else { "number" })
                            }
                            Type::Bool => Some(if lang == ScorerLang::Python { "bool" } else { "boolean" }),
                            _ => None,
                        };
                        let shape = type_schema(kind);
                        let scalar = scalar.map(str::to_string).or_else(|| {
                            contracts
                                .iter()
                                .find(|(_, schema)| schema == &shape)
                                .map(|(name, _)| name.clone())
                        });
                        if let Some(scalar) = scalar {
                            *annotation = Some(format!(
                                "{scalar} | {}",
                                if lang == ScorerLang::Python { "None" } else { "null" }
                            ));
                        } else if lang == ScorerLang::Typescript
                            && annotation.is_none()
                            && matches!(kind, Type::Unknown | Type::Value)
                        {
                            // it is what the functions it is handed to take, and with none of those nothing is read from it
                            *annotation = Some(match handed.get(name) {
                                Some(taken) if taken.ends_with("| null") => taken.clone(),
                                Some(taken) => format!("{taken} | null"),
                                None => "unknown".into(),
                            });
                        }
                    }
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::Array(items),
                        annotation,
                        ..
                    }) if items.is_empty() => {
                        if let Some(Type::List(item)) = env.names.get(name) {
                            let shape = type_schema(item);
                            if let Some((name, _)) = contracts.iter().find(|(_, schema)| schema == &shape) {
                                *annotation = Some(if lang == ScorerLang::Python {
                                    format!("list[{name}]")
                                } else {
                                    format!("Array<{name}>")
                                });
                            }
                        }
                        // TypeScript asks what an empty list holds: the list named for what is known of its
                        // items, and failing that the list the functions it is handed to are written with
                        if lang == ScorerLang::Typescript
                            && annotation.is_none()
                            && let Some(Type::List(item)) = env.names.get(name)
                        {
                            let shape = type_schema(item);
                            let listed =
                                (contracts.iter()).find(|(_, schema)| schema["type"] == "array" && schema["items"] == shape);
                            if let Some((name, _)) = listed {
                                *annotation = Some(name.clone());
                            }
                        }
                        if lang == ScorerLang::Typescript && annotation.is_none() {
                            let role = name.trim_end_matches(|digit: char| digit.is_ascii_digit());
                            let role: String = role
                                .chars()
                                .take(1)
                                .flat_map(char::to_uppercase)
                                .chain(role.chars().skip(1))
                                .collect();
                            let named = (contracts.iter()).find(|(name, schema)| *name == role && schema["type"] == "array");
                            *annotation = Some(match (handed.get(name), named) {
                                (Some(taken), _) => taken.clone(),
                                (None, Some((name, _))) => name.clone(),
                                (None, None) => "Array<Record<string, any>>".into(),
                            });
                        }
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        apply(body, env, contracts, handed, lang)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        apply(then_body, env, contracts, handed, lang);
                        apply(else_body, env, contracts, handed, lang);
                    }
                    _ => {}
                }
            }
        }
        // what each function takes under a name, which a value declared under that name before it is known is
        let handed: HashMap<String, String> = (functions.iter())
            .flat_map(|function| &function.parameters)
            .filter(|parameter| parameter.name != "context")
            .filter_map(|parameter| Some((parameter.name.clone(), parameter.annotation.clone()?)))
            .filter(|(_, taken)| !["unknown", "any"].contains(&taken.as_str()))
            .collect();
        for function in functions {
            let mut env = Environment {
                names: types.clone(),
                counts: counts.clone(),
                ..Environment::default()
            };
            env.returns = types
                .iter()
                .filter_map(|(name, kind)| name.strip_prefix('@').map(|name| (name.to_string(), kind.clone())))
                .collect();
            for parameter in &function.parameters {
                if let Some(annotation) = &parameter.annotation {
                    if let Some((_, schema)) = contracts.iter().find(|(name, _)| name == annotation) {
                        env.names.insert(parameter.name.clone(), schema_type(schema));
                    } else if let Some((_, schema)) = contracts
                        .iter()
                        .find(|(name, schema)| format!("{name}Item") == *annotation && schema["type"] == "array")
                    {
                        env.names.insert(parameter.name.clone(), schema_type(&schema["items"]));
                    }
                }
            }
            chosen(&mut function.body);
            infer(&function.body, &mut env, lang);
            // what is read from a list whose items are told in full is read as it is
            fn held(value: &Expr) -> Option<&str> {
                match value {
                    Expr::Name(name) => Some(name),
                    Expr::Index(target, _) => held(target),
                    _ => match value.operation() {
                        Some((Op::Index | Op::Value, [first, ..])) => held(first),
                        _ => None,
                    },
                }
            }
            code::rewrite(&mut function.body, &mut |value| {
                let Some((Op::Array | Op::Index | Op::Len | Op::Value, [first, ..])) = value.operation() else {
                    return;
                };
                let listed = held(first).is_some_and(
                    |name| matches!(env.names.get(name), Some(Type::List(item)) if matches!(**item, Type::Object(_))),
                );
                if listed {
                    *value = expression(value.clone(), &env, lang).0;
                }
            });
            code::rewrite(&mut function.body, &mut |value| {
                // Python counts an item from the end of a list by itself
                if lang == ScorerLang::Python
                    && let Some((Op::Index, [Expr::Name(list), at])) = value.operation()
                    && matches!(env.names.get(list), Some(Type::List(_)))
                {
                    let length = |value: &Expr| {
                        matches!(value, Expr::Call { function, args, .. }
                            if matches!(&**function, Expr::Name(name) if name == "len") && matches!(&args[..], [Expr::Name(of)] if of == list))
                    };
                    let place = match at {
                        Expr::Number(number) if number.parse::<u32>().is_ok() => Some(number.clone()),
                        Expr::Binary {
                            left,
                            op: BinOp::Sub,
                            right,
                        } if length(left) => match &**right {
                            Expr::Number(number) if number.parse::<u32>().is_ok_and(|back| back > 0) => {
                                Some(format!("-{number}"))
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(place) = place {
                        *value = Expr::Name(list.clone()).index(Expr::Number(place));
                    }
                }
            });
            if lang == ScorerLang::Typescript {
                // a result declared before the branch that computes it is null until then
                fn pending(body: &[Statement], found: &mut HashSet<String>) {
                    for statement in body {
                        match statement {
                            Statement::Variable(Variable::Declare {
                                name, value: Expr::Null, ..
                            }) => {
                                found.insert(name.clone());
                            }
                            Statement::Repeat { body, .. }
                            | Statement::TraceScope { body, .. }
                            | Statement::ForRange { body, .. } => pending(body, found),
                            Statement::If {
                                then_body, else_body, ..
                            } => {
                                pending(then_body, found);
                                pending(else_body, found);
                            }
                            _ => {}
                        }
                    }
                }
                let mut declared = HashSet::new();
                pending(&function.body, &mut declared);
                code::rewrite(&mut function.body, &mut |value| {
                    if let Expr::Index(target, _) | Expr::Member(target, _) = value
                        && (matches!(expression((**target).clone(), &env, lang).1, Type::Optional(_))
                            || matches!(&**target, Expr::Name(name) if declared.contains(name)))
                    {
                        **target = Expr::Required(target.clone());
                    }
                });
            }
            known(&mut function.body);
            apply(&mut function.body, &env, contracts, &handed, lang);
        }
    }
    // A value that is one thing or another by a condition is written as the choice between them,
    // in place of a declaration that an `if` then fills in on both sides.
    fn chosen(body: &mut Vec<Statement>) {
        let mut at = 0;
        while at < body.len() {
            match &mut body[at] {
                Statement::If {
                    then_body, else_body, ..
                } => {
                    chosen(then_body);
                    chosen(else_body);
                }
                Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                    chosen(body)
                }
                Statement::Function(function) => chosen(&mut function.body),
                _ => {}
            }
            let assigned = |side: &[Statement], declared: &str| match side {
                [
                    Statement::Variable(Variable::Assign {
                        name: Expr::Name(name),
                        value,
                    }),
                ] if name == declared => Some(value.clone()),
                _ => None,
            };
            if let [
                Statement::Variable(Variable::Declare {
                    name, value: Expr::Null, ..
                }),
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                },
                ..,
            ] = &body[at..]
                && let (Some(yes), Some(no)) = (assigned(then_body, name), assigned(else_body, name))
            {
                body[at] = Statement::Variable(Variable::Declare {
                    name: name.clone(),
                    value: Expr::Conditional {
                        condition: Box::new(condition.clone()),
                        yes: Box::new(yes),
                        no: Box::new(no),
                    },
                    mutable: false,
                    annotation: None,
                });
                body.remove(at + 1);
            }
            at += 1;
        }
    }
    // a value just compared with null is known where it is read, so it is read as it is
    fn known(body: &mut [Statement]) {
        fn plain(tested: &Expr) -> impl FnMut(&mut Expr) {
            let tested = format!("{tested:?}");
            move |value| {
                if let Expr::Required(inner) = value
                    && format!("{inner:?}") == tested
                {
                    *value = (**inner).clone();
                }
            }
        }
        fn within(body: &mut [Statement]) {
            for statement in body {
                match statement {
                    Statement::If {
                        condition,
                        then_body,
                        else_body,
                    } => {
                        if let Expr::Unary { op: UnaryOp::Not, value } = condition
                            && let Expr::Identity(tested, nothing) = &**value
                            && matches!(**nothing, Expr::Null)
                        {
                            code::rewrite(then_body, &mut plain(tested));
                        }
                        within(then_body);
                        within(else_body);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        within(body)
                    }
                    _ => {}
                }
            }
        }
        within(body);
        code::rewrite(body, &mut |value| {
            if let Expr::Conditional { condition, no, .. } = value
                && let Expr::Identity(tested, nothing) = &**condition
                && matches!(**nothing, Expr::Null)
            {
                code::rewrite_expr(no, &mut plain(tested));
            }
        });
    }

    fn observe(functions: &mut [code::Function], lang: ScorerLang) {
        for function in functions {
            if function.name != details_name(lang) {
                continue;
            }
            let mut result = Expr::Null;
            code::rewrite(&mut function.body, &mut |value| {
                if let Expr::Call { function, keywords, .. } = value
                    && matches!(&**function, Expr::Member(target, method) if method == "log" && matches!(&**target, Expr::Name(n) if n == "root"))
                    && let Some((_, value)) = keywords.iter().find(|(key, _)| key == "output")
                {
                    result = value.clone();
                }
            });
            code::rewrite(&mut function.body, &mut |value| match value {
                Expr::New { class, args } if class == "Span" => {
                    let mut arguments = args[..2].to_vec();
                    if let Some(key) = args.get(4) {
                        arguments.push(key.clone());
                    }
                    *value = Expr::call(Expr::from("context").member("trace"), arguments);
                }
                Expr::Call { function, .. } if matches!(&**function, Expr::Op(Op::Details)) => {
                    *value = Expr::call(Expr::from("context").member("finish"), vec![result.clone()]);
                }
                Expr::Name(name) if name == random_name(lang) => {
                    *value = Expr::from("context").member("random");
                }
                _ => {}
            });
            function.body.insert(
                0,
                Statement::Variable(Variable::constant(
                    "context",
                    Expr::New {
                        class: "ExecutionContext".into(),
                        args: vec!["logger".into(), random_name(lang).into()],
                    },
                )),
            );
        }
    }

    fn expand_results(functions: &mut [code::Function], lang: ScorerLang, types: &HashMap<String, Type>, counts: &Counts) {
        fn collect(body: &[Statement], used: &mut HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => {
                        used.insert(name.clone());
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        collect(body, used)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        collect(then_body, used);
                        collect(else_body, used);
                    }
                    _ => {}
                }
            }
        }
        fn simple(value: &Expr, env: &Environment, lang: ScorerLang) -> bool {
            match value {
                Expr::Name(_) | Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
                Expr::Index(target, key) => {
                    simple(target, env, lang)
                        && matches!((&expression((**target).clone(),env,lang).1,&**key), (Type::Object(fields),Expr::String(key)) if fields.contains_key(key))
                }
                _ => false,
            }
        }
        fn expand(body: &mut Vec<Statement>, used: &mut HashSet<String>, lang: ScorerLang, env: &Environment) {
            let mut output = Vec::new();
            for mut statement in std::mem::take(body) {
                match &mut statement {
                    Statement::Variable(Variable::Declare { value, .. }) => {
                        let object = match value {
                            Expr::Object(fields) => Some(fields),
                            Expr::Call { function, args, .. } if matches!(&**function, Expr::Op(Op::Value)) => {
                                match args.first_mut() {
                                    Some(Expr::Object(fields)) => Some(fields),
                                    _ => None,
                                }
                            }
                            _ => None,
                        };
                        if let Some(fields) = object
                            && fields.iter().any(|(_, v)| matches!(v, Expr::Conditional { .. }))
                        {
                            for (key, value) in fields {
                                if simple(value, env, lang) {
                                    continue;
                                }
                                let name = allocate(key, "", lang, used);
                                let initializer = std::mem::replace(value, Expr::Name(name.clone()));
                                if matches!(initializer, Expr::Conditional { .. }) {
                                    output.push(Statement::Variable(Variable::Declare {
                                        name: name.clone(),
                                        value: Expr::Null,
                                        mutable: true,
                                        annotation: None,
                                    }));
                                    output.extend(assign_value(&name, initializer));
                                } else {
                                    output.push(Statement::Variable(Variable::constant(name, initializer)));
                                }
                            }
                        }
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        expand(body, used, lang, env)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        expand(then_body, used, lang, env);
                        expand(else_body, used, lang, env);
                    }
                    _ => {}
                }
                output.push(statement);
            }
            *body = output;
        }
        for function in functions {
            let mut used: HashSet<_> = function.parameters.iter().map(|p| p.name.clone()).collect();
            collect(&function.body, &mut used);
            code::rewrite(&mut function.body, &mut |value| {
                if let Expr::Name(name) = value {
                    used.insert(name.clone());
                }
            });
            expand(
                &mut function.body,
                &mut used,
                lang,
                &Environment {
                    names: types.clone(),
                    counts: counts.clone(),
                    ..Environment::default()
                },
            );
        }
    }

    // A value a function keeps under the name of a step it calls would hide the step, so the value
    // says what it is instead.
    fn apart_from_steps(functions: &mut [code::Function], lang: ScorerLang) {
        let defined: HashSet<String> = functions.iter().map(|function| function.name.clone()).collect();
        fn declared(body: &mut [Statement], each: &mut dyn FnMut(&mut String)) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => each(name),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        declared(body, each)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        declared(then_body, each);
                        declared(else_body, each);
                    }
                    _ => {}
                }
            }
        }
        for function in functions {
            let mut hidden = Vec::new();
            declared(&mut function.body, &mut |name| {
                if defined.contains(name) && !hidden.contains(name) {
                    hidden.push(name.clone());
                }
            });
            if hidden.is_empty() {
                continue;
            }
            let mut used = defined.clone();
            code::rewrite(&mut function.body, &mut |value| {
                if let Expr::Name(name) = value {
                    used.insert(name.clone());
                }
            });
            used.extend(function.parameters.iter().map(|parameter| parameter.name.clone()));
            for old in hidden {
                let stem = match lang {
                    ScorerLang::Python => format!("{old}_value"),
                    ScorerLang::Typescript => format!("{old}Value"),
                };
                let mut new = stem.clone();
                let mut suffix = 2;
                while !used.insert(new.clone()) {
                    new = format!("{stem}{suffix}");
                    suffix += 1;
                }
                // a call keeps the name of the step, and every other read is of the value
                let called = format!("{old} called");
                code::rewrite(&mut function.body, &mut |value| {
                    if let Expr::Call { function, .. } = value
                        && let Expr::Name(name) = &mut **function
                        && *name == old
                    {
                        *name = called.clone();
                    }
                });
                code::rewrite(&mut function.body, &mut |value| {
                    if let Expr::Name(name) = value {
                        if *name == old {
                            *name = new.clone();
                        } else if *name == called {
                            *name = old.clone();
                        }
                    }
                });
                declared(&mut function.body, &mut |name| {
                    if *name == old {
                        *name = new.clone();
                    }
                });
            }
        }
    }

    fn local_names(functions: &mut [code::Function], lang: ScorerLang, numbered: &[(String, String)]) {
        let defined: HashSet<String> = functions.iter().map(|function| function.name.clone()).collect();
        fn declarations(body: &mut [Statement], names: &HashMap<String, String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => {
                        if let Some(new) = names.get(name) {
                            *name = new.clone();
                        }
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        declarations(body, names)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        declarations(then_body, names);
                        declarations(else_body, names);
                    }
                    _ => {}
                }
            }
        }
        // a name nothing reads is still a name the function has
        fn declared(body: &[Statement], found: &mut HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => {
                        found.insert(name.clone());
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        declared(body, found)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        declared(then_body, found);
                        declared(else_body, found);
                    }
                    _ => {}
                }
            }
        }
        for function in functions {
            if function.exported || function.name.starts_with('_') {
                continue;
            }
            let mut used = HashSet::new();
            code::rewrite(&mut function.body, &mut |e| {
                if let Expr::Name(n) = e {
                    used.insert(n.clone());
                }
            });
            declared(&function.body, &mut used);
            used.extend(function.parameters.iter().map(|p| p.name.clone()));
            let mut names = HashMap::new();
            if !used.contains("parent")
                && let Some(Statement::Variable(Variable::Declare {
                    value: Expr::New { class, args },
                    ..
                })) = function.body.first()
                && class == "Span"
                && let Some(Expr::Name(parent)) = args.get(2)
                && function.parameters.iter().any(|p| &p.name == parent)
            {
                names.insert(parent.clone(), "parent".into());
            }
            for suffix in ["span", "request", "result"] {
                let old = if lang == ScorerLang::Python {
                    format!("{}_{suffix}", function.name)
                } else {
                    format!("{}{}{}", function.name, suffix[..1].to_uppercase(), &suffix[1..])
                };
                if used.contains(&old) && !used.contains(suffix) {
                    names.insert(old, suffix.to_string());
                    continue;
                }
                // a function numbered apart from another has its number at the end of its span's name
                let digits = function.name.len() - function.name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
                if digits == 0 {
                    continue;
                }
                let (stem, number) = function.name.split_at(function.name.len() - digits);
                let old = if lang == ScorerLang::Python {
                    let stem = stem.trim_end_matches('_');
                    if suffix == "span" {
                        format!("{stem}_span_{number}")
                    } else {
                        format!("{stem}_span_{number}_{suffix}")
                    }
                } else if suffix == "span" {
                    format!("{stem}Span{number}")
                } else {
                    format!("{stem}Span{number}{}{}", suffix[..1].to_uppercase(), &suffix[1..])
                };
                if used.contains(&old) && !used.contains(suffix) {
                    names.insert(old, suffix.to_string());
                }
            }
            // Prefer the request's role over the generated name of its owning span.
            for parameter in &function.parameters {
                if names.contains_key(&parameter.name) {
                    continue;
                }
                if (parameter.name.ends_with("_request") || parameter.name.ends_with("Request")) && !used.contains("input") {
                    names.insert(parameter.name.clone(), "input".into());
                    used.insert("input".into());
                }
            }
            // a span numbered apart from one in another function needs no number here
            let mut spans: Vec<_> = used.iter().cloned().collect();
            spans.sort();
            for old in spans {
                let mark = if lang == ScorerLang::Python { "_span_" } else { "Span" };
                let Some(at) = old.find(mark) else { continue };
                let rest = &old[at + mark.len()..];
                let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                if digits == 0 || names.contains_key(&old) {
                    continue;
                }
                // what a step gives is named after the step alone, as it is where the step has no number
                let kept = match (rest.len() == digits, lang) {
                    (false, _) => "",
                    (true, ScorerLang::Python) => "_span",
                    (true, ScorerLang::Typescript) => "Span",
                };
                let new = format!("{}{kept}{}", &old[..at], &rest[digits..]);
                if !used.contains(&new) && !names.values().any(|name| name == &new) {
                    used.insert(new.clone());
                    names.insert(old, new);
                }
            }
            let mut candidates: Vec<_> = used.iter().cloned().collect();
            candidates.sort();
            for old in candidates {
                if names.contains_key(&old) {
                    continue;
                }
                let Some(stem) = old.strip_suffix("_result").or_else(|| old.strip_suffix("Result")) else {
                    continue;
                };
                for verb in ["lookup", "check", "draft", "get", "fetch", "create"] {
                    let Some(rest) = stem.strip_prefix(verb) else { continue };
                    let rest = rest.trim_start_matches('_');
                    if rest.is_empty() {
                        continue;
                    }
                    let mut new = rest[..1].to_lowercase() + &rest[1..];
                    if used.contains(&new) || names.values().any(|n| n == &new) {
                        new = if lang == ScorerLang::Python {
                            format!("{new}_{verb}")
                        } else {
                            format!("{new}{}{}", verb[..1].to_uppercase(), &verb[1..])
                        };
                    }
                    if !used.contains(&new) && !names.values().any(|n| n == &new) {
                        used.insert(new.clone());
                        names.insert(old.clone(), new);
                    }
                    break;
                }
            }
            // a name numbered to keep it apart from another function's local needs no number here
            // a helper numbered apart is a function, which keeps its name wherever it is called
            for (name, plain) in numbered {
                // two that share a plain name both keep the names that tell them apart
                let alone = !numbered
                    .iter()
                    .any(|(other, shared)| other != name && shared == plain && used.contains(other));
                if used.contains(name)
                    && alone
                    && !defined.contains(name)
                    && !names.contains_key(name)
                    && !used.contains(plain)
                    && !defined.contains(plain)
                    && !names.values().any(|taken| taken == plain)
                {
                    used.insert(plain.clone());
                    names.insert(name.clone(), plain.clone());
                }
            }
            for parameter in &mut function.parameters {
                if let Some(name) = names.get(&parameter.name) {
                    parameter.name = name.clone();
                }
                if lang == ScorerLang::Typescript {
                    if parameter.name == "parent" {
                        parameter.annotation = Some("Span".into());
                    }
                    if parameter.name == "randomSource" {
                        parameter.annotation = Some("() => number".into());
                    }
                }
            }
            declarations(&mut function.body, &names);
            code::rewrite(&mut function.body, &mut |e| {
                if let Expr::Name(n) = e
                    && let Some(new) = names.get(n)
                {
                    *n = new.clone();
                }
            });
        }
    }

    // A business function owns its span. The parent retains the span only for
    // detailed trace inspection; the caller receives the ordinary return value.
    fn own_traces(functions: &mut [code::Function]) {
        // the spans a body makes, in the blocks it holds too: a step a composition arrives at in
        // several places is one function, declared beside the loop that calls it
        fn made(body: &[Statement], constructors: &mut HashMap<String, Expr>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare {
                        name,
                        value: Expr::New { class, args },
                        ..
                    }) if class == "Span" && args.len() == 4 => {
                        constructors.insert(
                            name.clone(),
                            Expr::New {
                                class: class.clone(),
                                args: args.clone(),
                            },
                        );
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        made(body, constructors)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        made(then_body, constructors);
                        made(else_body, constructors);
                    }
                    _ => {}
                }
            }
        }
        // `spans` and `owned` are those of the bodies around this one
        fn convert(body: &mut Vec<Statement>, spans: &HashMap<String, Expr>, owned: &HashMap<String, String>) {
            let mut spans = spans.clone();
            let mut constructors = HashMap::<String, Expr>::new();
            made(body, &mut constructors);
            let mut owned = owned.clone();
            for statement in body.iter_mut() {
                if let Statement::Function(function) = statement
                    && let Some(parameter) = function.parameters.first()
                    && let Some(mut constructor) = constructors.get(&parameter.name).cloned()
                {
                    let frame = parameter.name.clone();
                    if let Expr::New { args, .. } = &mut constructor {
                        spans.insert(
                            frame.clone(),
                            Expr::op(Op::Child, vec![args[2].clone(), Expr::string(&frame)]),
                        );
                        args.push(Expr::string(&frame));
                    }
                    function.parameters.remove(0);
                    function
                        .body
                        .insert(0, Statement::Variable(Variable::constant(&frame, constructor)));
                    owned.insert(function.name.clone(), frame);
                }
            }
            body.retain(|statement| {
                if let Statement::Variable(Variable::Declare { name, .. }) = statement {
                    return !spans.contains_key(name);
                }
                if let Statement::Variable(Variable::Assign {
                    value: Expr::Name(name), ..
                }) = statement
                {
                    return !spans.contains_key(name);
                }
                true
            });
            for statement in body.iter_mut() {
                if let Statement::Variable(
                    Variable::Declare {
                        value: Expr::Call { function, args, .. },
                        ..
                    }
                    | Variable::Assign {
                        value: Expr::Call { function, args, .. },
                        ..
                    },
                ) = statement
                    && let Some(name) = function.called()
                    && owned.contains_key(name)
                {
                    args.remove(0);
                }
                match statement {
                    Statement::Function(function) => convert(&mut function.body, &HashMap::new(), &HashMap::new()),
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        convert(body, &spans, &owned)
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        convert(then_body, &spans, &owned);
                        convert(else_body, &spans, &owned);
                    }
                    _ => {}
                }
            }
            // Rewrite outside the function which owns a binding, including sibling
            // functions that may still inspect another step's trace fields.
            for statement in body.iter_mut() {
                if matches!(statement, Statement::Function(f) if owned.contains_key(&f.name)) {
                    if let Statement::Function(f) = statement {
                        let own = &owned[&f.name];
                        code::rewrite(&mut f.body, &mut |value| {
                            if let Expr::Name(name) = value
                                && name != own
                                && let Some(replacement) = spans.get(name)
                            {
                                *value = replacement.clone();
                            }
                        });
                    }
                } else {
                    code::rewrite(std::slice::from_mut(statement), &mut |value| {
                        if let Expr::Name(name) = value
                            && let Some(replacement) = spans.get(name)
                        {
                            *value = replacement.clone();
                        }
                    });
                }
            }
        }
        for function in functions {
            convert(&mut function.body, &HashMap::new(), &HashMap::new());
        }
    }

    // Closure conversion: module-level functions receive their lexical dependencies
    // explicitly. Capture arguments are read at the call site, never at definition time.
    fn hoist(functions: &mut Vec<code::Function>, lang: ScorerLang) {
        fn extract(body: &mut Vec<Statement>, extracted: &mut Vec<code::Function>) {
            let mut kept = Vec::new();
            for mut statement in std::mem::take(body) {
                match &mut statement {
                    Statement::Function(function) => {
                        extract(&mut function.body, extracted);
                        extracted.push(function.clone());
                        continue;
                    }
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        extract(then_body, extracted);
                        extract(else_body, extracted);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } | Statement::ForRange { body, .. } => {
                        extract(body, extracted)
                    }
                    _ => {}
                }
                kept.push(statement);
            }
            *body = kept;
        }
        fn locals(body: &[Statement], names: &mut HashSet<String>) {
            for statement in body {
                match statement {
                    Statement::Variable(Variable::Declare { name, .. }) => {
                        names.insert(name.clone());
                    }
                    Statement::ForRange { index, body, .. } => {
                        names.insert(index.clone());
                        locals(body, names);
                    }
                    Statement::Repeat { body, .. } | Statement::TraceScope { body, .. } => locals(body, names),
                    Statement::If {
                        then_body, else_body, ..
                    } => {
                        locals(then_body, names);
                        locals(else_body, names);
                    }
                    _ => {}
                }
            }
        }
        let mut extracted = Vec::new();
        for f in functions.iter_mut() {
            extract(&mut f.body, &mut extracted);
        }
        let mut bindings = HashSet::new();
        for f in functions.iter().chain(&extracted) {
            locals(&f.body, &mut bindings);
            bindings.extend(f.parameters.iter().map(|p| p.name.clone()));
        }
        let mut captures: HashMap<String, Vec<String>> = extracted.iter().map(|f| (f.name.clone(), vec![])).collect();
        loop {
            let previous = captures.clone();
            for f in &extracted {
                let mut owned = HashSet::new();
                locals(&f.body, &mut owned);
                owned.extend(f.parameters.iter().map(|p| p.name.clone()));
                let refs = code::references(&f.body);
                let mut needed = HashSet::new();
                for dependency in refs {
                    let name = match dependency {
                        Dependency::Variable(n) | Dependency::Field(n, _) | Dependency::Child(n, _) => n,
                    };
                    if bindings.contains(&name) {
                        needed.insert(name.clone());
                    }
                    if let Some(transitive) = previous.get(&name) {
                        needed.extend(transitive.iter().cloned());
                    }
                }
                needed.retain(|n| !owned.contains(n));
                let mut needed: Vec<_> = needed.into_iter().collect();
                // the context comes first in every step, so that it stands in one place whatever else a step takes
                needed.sort_by_key(|name| (name != "context", name.clone()));
                captures.insert(f.name.clone(), needed);
            }
            if captures == previous {
                break;
            }
        }
        for f in functions.iter_mut().chain(extracted.iter_mut()) {
            code::rewrite(&mut f.body, &mut |expr| {
                if let Expr::Call { function, args, .. } = expr
                    && let Some(name) = function.called()
                    && let Some(names) = captures.get(name)
                {
                    args.splice(0..0, names.iter().cloned().map(Expr::Name));
                }
            });
        }
        for f in &mut extracted {
            let params = captures[&f.name].iter().map(|name| {
                let p = code::Parameter::new(name);
                if lang == ScorerLang::Typescript { p.typed("any") } else { p }
            });
            f.parameters.splice(0..0, params);
        }
        extracted.append(functions);
        *functions = extracted;
    }

    // The local that holds a value a control-flow scope keeps for its caller.
    fn field_local(frame: &str, field: &str, lang: ScorerLang) -> String {
        let stem = frame
            .strip_suffix("_span")
            .or_else(|| frame.strip_suffix("Span"))
            .unwrap_or(frame);
        if lang == ScorerLang::Python {
            format!("{stem}_{field}")
        } else {
            format!("{stem}{}{}", field[..1].to_uppercase(), &field[1..])
        }
    }
    fn export_name(field: &str) -> &str {
        match field {
            "input" => "request",
            "output" => "result",
            field => field,
        }
    }
    fn label(env: &Environment, frame: &str, key: &str, lang: ScorerLang) -> String {
        env.labels
            .get(&(frame.into(), key.into()))
            .cloned()
            .unwrap_or_else(|| field_name(frame, key, lang))
    }
    fn stem(frame: &str) -> &str {
        frame
            .strip_suffix("_span")
            .or_else(|| frame.strip_suffix("Span"))
            .unwrap_or(frame)
    }
    // The fields of a step that are read outside it, and the steps inside it that are. A later step
    // reads those through what this one returns, so it carries them with its output.
    type Carried = (String, String, Expr, Type);
    fn handed_back(env: &Environment, frame: &str, lang: ScorerLang) -> (Vec<String>, Vec<Carried>) {
        let mut fields = env.exports.get(frame).cloned().unwrap_or_default();
        let mut children = Vec::new();
        for key in env.nested.get(frame).into_iter().flatten() {
            let field = stem(key).to_string();
            if field == "request" || field == "result" {
                continue;
            }
            let (value, kind) = if let Some(kind) = env.steps.get(key) {
                let result = label(env, key, "output", lang);
                // a step that hands nothing back, or ran where its result cannot be seen from here, is not carried
                if matches!(kind, Type::Product(step) if !step.bundled() && matches!(step.output, Type::Null))
                    || !env.names.contains_key(&result)
                {
                    continue;
                }
                (Expr::Name(result), kind.clone())
            } else {
                continue;
            };
            children.push((key.clone(), field, value, kind));
        }
        let returns =
            (env.fields.get(&(frame.to_string(), "output".to_string()))).is_some_and(|(_, kind)| !matches!(kind, Type::Null));
        if !children.is_empty() && returns && !fields.iter().any(|key| key == "output") {
            fields.push("output".into());
            fields.sort();
        }
        (fields, children)
    }
    fn field_name(frame: &str, key: &str, lang: ScorerLang) -> String {
        let stem = frame
            .strip_suffix("_span")
            .or_else(|| frame.strip_suffix("Span"))
            .unwrap_or(frame);
        let suffix = if key == "input" { "request" } else { "result" };
        if lang == ScorerLang::Python {
            format!("{stem}_{suffix}")
        } else {
            format!("{stem}{}{}", suffix[..1].to_uppercase(), &suffix[1..])
        }
    }
    fn block(
        statements: Vec<Statement>,
        env: &mut Environment,
        lang: ScorerLang,
        return_frame: Option<&str>,
    ) -> Vec<Statement> {
        let mut output = Vec::new();
        let mut pending = statements.into_iter().collect::<std::collections::VecDeque<_>>();
        while let Some(statement) = pending.pop_front() {
            match statement {
                Statement::Function(mut function) => {
                    for dependency in code::references(&function.body) {
                        if let Dependency::Variable(name) = dependency {
                            env.captured.insert(name);
                        }
                    }
                    let mut child_env = env.clone();
                    let lift = match function.body.first() {
                        Some(Statement::Variable(Variable::Declare {
                            name,
                            value: Expr::New { class, args },
                            ..
                        })) if class == "Span"
                            && matches!(args.get(1),Some(Expr::String(kind)) if ["task","tool","llm","function"].contains(&kind.as_str()))
                            && matches!(function.body.get(1), Some(Statement::TraceScope { .. })) =>
                        {
                            Some((
                                name.clone(),
                                Expr::New {
                                    class: class.clone(),
                                    args: args.clone(),
                                },
                            ))
                        }
                        _ => None,
                    };
                    if let Some((frame, constructor)) = lift {
                        child_env
                            .names
                            .insert(frame.clone(), Type::Span(HashMap::new(), HashMap::new()));
                        function.body.remove(0);
                        let parameter = code::Parameter::new(&frame);
                        function.parameters.insert(
                            0,
                            if lang == ScorerLang::Typescript {
                                parameter.typed("Span")
                            } else {
                                parameter
                            },
                        );
                        function.body = block(function.body, &mut child_env, lang, Some(&frame));
                        let kind = child_env
                            .fields
                            .get(&(frame.clone(), "output".into()))
                            .map(|(_, t)| t.clone())
                            .unwrap_or(Type::Null);
                        let (fields, children) = handed_back(&child_env, &frame, lang);
                        env.lifted.insert(
                            function.name.clone(),
                            Lifted {
                                result: label(env, &frame, "output", lang),
                                frame: frame.clone(),
                                constructor,
                                span: child_env.names.get(&frame).cloned().unwrap_or(Type::Unknown),
                                step: Step {
                                    output: kind,
                                    fields: fields
                                        .into_iter()
                                        .map(|key| {
                                            let kind = child_env
                                                .fields
                                                .get(&(frame.clone(), key.clone()))
                                                .map(|(_, t)| t.clone())
                                                .unwrap_or(Type::Null);
                                            (key, kind)
                                        })
                                        .collect(),
                                    children: children
                                        .into_iter()
                                        .map(|(key, field, _, kind)| (key, (field, kind)))
                                        .collect(),
                                },
                            },
                        );
                        if lang == ScorerLang::Typescript {
                            function.returns = Some("any".into());
                        }
                    } else {
                        function.body = block(function.body, &mut child_env, lang, None);
                    }
                    fn returned(body: &[Statement]) -> Option<&Expr> {
                        match body.last()? {
                            Statement::Return(value) => Some(value),
                            Statement::TraceScope { body, .. } => returned(body),
                            _ => None,
                        }
                    }
                    if let Some(value) = returned(&function.body) {
                        env.returns
                            .insert(function.name.clone(), expression(value.clone(), &child_env, lang).1);
                    }
                    if let Some(kind) = env.returns.get(&function.name) {
                        env.types.borrow_mut().insert(format!("@{}", function.name), kind.clone());
                    }
                    output.push(Statement::Function(function));
                }
                Statement::Variable(Variable::Declare {
                    name,
                    value,
                    mutable,
                    annotation,
                }) => {
                    if let Expr::Call {
                        function,
                        args,
                        keywords,
                    } = &value
                        && let Some(callee) = function.called()
                        && let Some(lift) = env.lifted.get(callee).cloned()
                    {
                        let constructor = expression(lift.constructor.clone(), env, lang).0;
                        output.push(Statement::Variable(Variable::constant(&lift.frame, constructor)));
                        let mut args = args.clone();
                        args.insert(0, lift.frame.clone().into());
                        let call = Expr::Call {
                            function: function.clone(),
                            args,
                            keywords: keywords.clone(),
                        };
                        output.push(Statement::Variable(Variable::constant(&lift.result, call)));
                        env.names.insert(lift.frame.clone(), lift.span.clone());
                        let bundled = lift.step.bundled();
                        let result = Expr::from(lift.result.clone());
                        let output_value = if bundled {
                            result.clone().index(Expr::string("result"))
                        } else {
                            result.clone()
                        };
                        env.names.insert(lift.result.clone(), lift.step.shape());
                        env.steps
                            .insert(lift.frame.clone(), Type::Product(Box::new(lift.step.clone())));
                        env.outputs
                            .insert(lift.frame.clone(), (output_value, lift.step.output.clone()));
                        for (field, kind) in &lift.step.fields {
                            let value = if bundled {
                                result.clone().index(Expr::string(export_name(field)))
                            } else {
                                result.clone()
                            };
                            env.fields.insert((lift.frame.clone(), field.clone()), (value, kind.clone()));
                        }
                        continue;
                    }
                    let was_lazy = matches!(&value,Expr::Call{function,..} if matches!(&**function,Expr::Op(Op::Lazy)));
                    // a list written empty and added to later is not known to be empty
                    let grows = matches!(&value, Expr::Array(items) if items.is_empty())
                        && pending.iter().any(|later| appends(later, &name));
                    let (mut value, mut kind) = expression(value, env, lang);
                    if grows {
                        kind = Type::List(Box::new(Type::Value));
                    }
                    if was_lazy && !matches!(&value,Expr::Call{function,..} if matches!(&**function,Expr::Op(Op::Lazy))) {
                        env.eager.insert(name.clone());
                    }
                    if let Expr::Call { function, args, .. } = &value
                        && matches!(&**function, Expr::Op(Op::Lazy))
                        && let Some(Expr::Lambda {
                            parameters,
                            value: inner,
                        }) = args.first()
                        && parameters.is_empty()
                        && infallible(inner, env, lang)
                    {
                        let (v, t) = expression((**inner).clone(), env, lang);
                        value = v;
                        kind = t;
                        env.eager.insert(name.clone());
                    }
                    if let Expr::Call { function, args, .. } = &value
                        && matches!(&**function, Expr::Op(Op::Lazy))
                        && let Some(Expr::Lambda { parameters, value }) = args.first()
                        && parameters.is_empty()
                    {
                        env.pending.insert(name.clone(), (**value).clone());
                    }
                    env.names.insert(name.clone(), kind);
                    output.push(Statement::Variable(Variable::Declare {
                        name,
                        value,
                        mutable,
                        annotation,
                    }));
                }
                Statement::Evaluate(Expr::Call {
                    function,
                    args,
                    keywords,
                }) if matches!(&*function,Expr::Member(_,method) if method=="log") => {
                    let frame = match &*function {
                        Expr::Member(frame, _) => match &**frame {
                            Expr::Name(name) => Some(name.clone()),
                            _ => None,
                        },
                        _ => None,
                    };
                    let mut fields = Vec::new();
                    for (key, value) in keywords {
                        materialize(&value, env, &mut output, lang);
                        let (mut value, mut kind) = expression(value, env, lang);
                        if frame.as_deref() == Some("root")
                            && key == "input"
                            && let Some(input) = &env.input
                        {
                            value = Expr::call(
                                if lang == ScorerLang::Python {
                                    "parse_input"
                                } else {
                                    "parseInput"
                                },
                                vec![value],
                            );
                            kind = input.clone();
                        }
                        if let Some(frame) = &frame
                            && ["input", "output"].contains(&key.as_str())
                        {
                            let name = label(env, frame, &key, lang);
                            if matches!(value, Expr::Null) {
                                // a step with nothing to hand back holds nothing under a name
                                if let Some(Type::Span(fields, _)) = env.names.get_mut(frame) {
                                    fields.insert(key.clone(), Type::Null);
                                }
                                env.fields.insert((frame.clone(), key.clone()), (Expr::Null, Type::Null));
                                fields.push((key, Expr::Null));
                                continue;
                            }
                            if matches!(value, Expr::Conditional { .. }) {
                                output.push(Statement::Variable(Variable::Declare {
                                    name: name.clone(),
                                    value: Expr::Null,
                                    mutable: true,
                                    annotation: None,
                                }));
                                // the name starts as null, so only a value is assigned to it
                                let assign = |value| assign_value(&name, value).remove(0);
                                output.extend(where_present(&value, &assign).unwrap_or_else(|| assign_value(&name, value)));
                            } else {
                                output.push(Statement::Variable(Variable::constant(&name, value)));
                            }
                            env.names.insert(name.clone(), kind.clone());
                            if let Some(Type::Span(fields, _)) = env.names.get_mut(frame) {
                                fields.insert(key.clone(), kind.clone());
                            }
                            env.fields.insert((frame.clone(), key.clone()), (name.clone().into(), kind));
                            fields.push((key, name.into()));
                        } else if let Some(frame) = &frame
                            && env.exports.get(frame).is_some_and(|keys| keys.contains(&key))
                            && !matches!(value, Expr::Null)
                        {
                            // a field read from outside its step is held under a name, so the step can hand it back
                            let name = field_local(frame, &key, lang);
                            output.push(Statement::Variable(Variable::constant(&name, value)));
                            env.names.insert(name.clone(), kind.clone());
                            env.fields.insert((frame.clone(), key.clone()), (name.clone().into(), kind));
                            fields.push((key, name.into()));
                        } else if key == "error"
                            && let Some(logged) = where_present(&value, &|value| {
                                Statement::Evaluate(Expr::Call {
                                    function: function.clone(),
                                    args: args.clone(),
                                    keywords: vec![(key.clone(), value)],
                                })
                            })
                        {
                            // an error is logged only where there is one
                            output.extend(logged);
                        } else {
                            fields.push((key, value));
                        }
                    }
                    if !fields.is_empty() {
                        output.push(Statement::Evaluate(Expr::Call {
                            function,
                            args,
                            keywords: fields,
                        }));
                    }
                }
                Statement::Variable(Variable::Assign { name, value }) => {
                    let (value, kind) = expression(value, env, lang);
                    // a name assigned again holds either of what it was given
                    if let Expr::Name(target) = &name
                        && let Some(known) = env.names.get(target).cloned()
                    {
                        env.names.insert(target.clone(), join(known, kind.clone()));
                    }
                    if let Expr::Index(target, key) = &name
                        && let Expr::Member(frame, member) = &**target
                        && let Expr::Name(frame) = &**frame
                        && let Expr::String(key) = &**key
                        && let Some(Type::Span(fields, children)) = env.names.get_mut(frame)
                    {
                        if member == "children" {
                            children.insert(key.clone(), kind.clone());
                        } else if member == "fields" {
                            fields.insert(key.clone(), kind.clone());
                        }
                    }
                    // what a step keeps for its caller is part of what it returns, not a field of its span
                    if let Expr::Index(target, key) = &name
                        && let Expr::Member(frame, member) = &**target
                        && member == "fields"
                        && let Expr::Name(frame) = &**frame
                        && Some(frame.as_str()) == return_frame
                        && let Expr::String(key) = &**key
                    {
                        env.fields.insert((frame.clone(), key.clone()), (value, kind));
                        continue;
                    }
                    output.push(Statement::Variable(Variable::Assign {
                        name: expression(name, env, lang).0,
                        value,
                    }));
                }
                Statement::Return(value) => {
                    let value = if matches!(&value,Expr::Name(name) if Some(name.as_str())==return_frame) {
                        let frame = return_frame.unwrap();
                        let (fields, children) = handed_back(env, frame, lang);
                        if fields.iter().any(|key| key != "output") || !children.is_empty() {
                            Expr::Object(
                                fields
                                    .iter()
                                    .map(|key| {
                                        (
                                            export_name(key).into(),
                                            env.fields
                                                .get(&(frame.into(), key.clone()))
                                                .map(|(v, _)| v.clone())
                                                .unwrap_or(Expr::Null),
                                        )
                                    })
                                    .chain(children.into_iter().map(|(_, field, value, _)| (field, value)))
                                    .collect(),
                            )
                        } else {
                            env.fields
                                .get(&(frame.into(), "output".into()))
                                .map(|(v, _)| v.clone())
                                .unwrap_or(Expr::Null)
                        }
                    } else {
                        value
                    };
                    output.push(Statement::Return(expression(value, env, lang).0));
                }
                Statement::Evaluate(value) => output.push(Statement::Evaluate(expression(value, env, lang).0)),
                Statement::Raise(value) => output.push(Statement::Raise(expression(value, env, lang).0)),
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                } => {
                    let mut yes = env.clone();
                    let mut no = env.clone();
                    // a condition is computed where it is tested, so what it reads is taken here
                    materialize(&condition, env, &mut output, lang);
                    for side in [&mut yes, &mut no] {
                        side.names = env.names.clone();
                        side.eager = env.eager.clone();
                        side.pending = env.pending.clone();
                    }
                    let condition = expression(condition, env, lang).0;
                    let mut then_body = block(then_body, &mut yes, lang, return_frame);
                    let mut else_body = block(else_body, &mut no, lang, return_frame);
                    for (name, kind) in &mut env.names {
                        if let (Some(a), Some(b)) = (yes.names.get(name), no.names.get(name)) {
                            *kind = join(a.clone(), b.clone());
                        }
                    }
                    // a step that ran on one side is there to read afterwards, and is null where it did not run
                    let before: HashSet<String> = env.steps.keys().cloned().collect();
                    env.steps.extend(yes.steps.clone());
                    env.steps.extend(no.steps.clone());
                    for (side, body) in [(&yes, &mut then_body), (&no, &mut else_body)] {
                        keep_results(env, side, body, &mut output, &before, false, lang);
                    }
                    output.push(Statement::If {
                        condition,
                        then_body,
                        else_body,
                    });
                }
                loop_statement @ (Statement::ForRange { .. } | Statement::Repeat { .. }) => {
                    let (index, count, body) = match loop_statement {
                        Statement::ForRange { index, count, body } => (Some(index), count, body),
                        Statement::Repeat { condition, body } => (None, condition, body),
                        _ => unreachable!(),
                    };
                    let count = expression(count, env, lang).0;
                    let mut inside = env.clone();
                    let mut body = block(body, &mut inside, lang, return_frame);
                    // a loop that can stop is read afterwards for what ran in its last iteration
                    if index.is_none() {
                        // only what something after the loop reads is kept past it
                        let later: Vec<Statement> = pending.iter().cloned().collect();
                        let mut before: HashSet<String> = env.steps.keys().cloned().collect();
                        for frame in inside.steps.keys() {
                            let read = code::references(&later).iter().any(|dependency| match dependency {
                                Dependency::Child(_, key) => key == frame,
                                Dependency::Field(owner, _) => owner.strip_suffix("_selected").unwrap_or(owner) == frame,
                                Dependency::Variable(_) => false,
                            });
                            if !read {
                                before.insert(frame.clone());
                            }
                        }
                        env.steps.extend(inside.steps.clone());
                        keep_results(env, &inside, &mut body, &mut output, &before, true, lang);
                        // a name assigned in the loop holds what any iteration gave it
                        for (name, kind) in &mut env.names {
                            if let Some(given) = inside.names.get(name) {
                                *kind = join(kind.clone(), given.clone());
                            }
                        }
                    }
                    output.push(match index {
                        Some(index) => Statement::ForRange { index, count, body },
                        None => Statement::Repeat { condition: count, body },
                    });
                }
                Statement::TraceScope { scope, body } => output.push(Statement::TraceScope {
                    scope,
                    body: block(body, env, lang, return_frame),
                }),
            }
        }
        declare_before_reads(&mut output, &env.eager);
        code::rewrite(&mut output, &mut |value| {
            if let Expr::Call {
                function,
                args,
                keywords,
            } = value
                && args.is_empty()
                && keywords.is_empty()
                && let Some(name) = function.called()
                && env.eager.contains(name)
            {
                *value = Expr::Name(name.to_owned());
            }
        });
        inline_local_reads(&mut output);
        env.types.borrow_mut().extend(env.names.clone());
        output
    }

    // A step that ran inside a branch, or inside a loop that can stop, is there to read afterwards,
    // and is null where it did not run. Its result is declared null before the branch or the loop
    // and assigned where the step runs. In a loop a step that may not run is null again at the start
    // of each iteration, so a iteration it did not run in does not read as the iteration before.
    fn keep_results(
        env: &mut Environment,
        inside: &Environment,
        body: &mut Vec<Statement>,
        output: &mut Vec<Statement>,
        before: &HashSet<String>,
        rounds: bool,
        lang: ScorerLang,
    ) {
        let mut ran: Vec<&String> = (inside.steps.keys()).filter(|frame| !before.contains(*frame)).collect();
        ran.sort();
        for frame in ran {
            let result = label(env, frame, "output", lang);
            let declared = |statement: &Statement| matches!(statement, Statement::Variable(Variable::Declare { name, .. }) if *name == result);
            let Some(place) = body.iter().position(declared) else {
                continue;
            };
            // a step that hands nothing back is run for what it does, and nothing is kept of it
            if matches!(inside.names.get(&result), Some(Type::Null) | None) {
                continue;
            }
            match &body[place] {
                // a step that ran inside a branch of its own is already null before it
                Statement::Variable(Variable::Declare {
                    value: Expr::Null,
                    mutable: true,
                    ..
                }) if !rounds => {
                    body.remove(place);
                }
                Statement::Variable(Variable::Declare { value, .. }) => {
                    body[place] = Statement::Variable(Variable::Assign {
                        name: result.clone().into(),
                        value: value.clone(),
                    });
                }
                _ => {}
            }
            // a step that runs in more than one branch is declared once before them
            if !output.iter().any(declared) {
                output.push(Statement::Variable(Variable::Declare {
                    name: result.clone(),
                    value: Expr::Null,
                    mutable: true,
                    annotation: None,
                }));
            }
            // what is read through the result is null where the result is
            let nullable = |value: &Expr| match value {
                Expr::Name(name) if *name == result => value.clone(),
                Expr::Null => Expr::Null,
                Expr::Conditional { condition, .. } if matches!(&**condition, Expr::Identity(tested, null) if matches!(&**tested, Expr::Name(name) if *name == result) && matches!(&**null, Expr::Null)) => {
                    value.clone()
                }
                value => Expr::Conditional {
                    condition: Box::new(Expr::Identity(Box::new(result.clone().into()), Box::new(Expr::Null))),
                    yes: Box::new(Expr::Null),
                    no: Box::new(value.clone()),
                },
            };
            if let Some(kind) = inside.names.get(&result) {
                env.names.insert(result.clone(), join(Type::Null, kind.clone()));
            }
            if let Some((value, kind)) = inside.outputs.get(frame) {
                env.outputs
                    .insert(frame.clone(), (nullable(value), join(Type::Null, kind.clone())));
            }
            for ((owner, field), (value, kind)) in &inside.fields {
                if owner == frame {
                    env.fields.insert(
                        (owner.clone(), field.clone()),
                        (nullable(value), join(Type::Null, kind.clone())),
                    );
                }
            }
            env.steps.insert(frame.clone(), join(Type::Null, inside.steps[frame].clone()));
        }
    }

    // whether a statement adds to a list held under a name, itself or in what it holds
    fn appends(statement: &Statement, list: &str) -> bool {
        let within = |body: &[Statement]| body.iter().any(|inner| appends(inner, list));
        match statement {
            Statement::Evaluate(Expr::Call { function, .. }) => {
                matches!(&**function, Expr::Member(target, method)
                    if (method == "append" || method == "push") && matches!(&**target, Expr::Name(name) if name == list))
            }
            Statement::Function(function) => within(&function.body),
            Statement::If {
                then_body, else_body, ..
            } => within(then_body) || within(else_body),
            Statement::Repeat { body, .. } | Statement::ForRange { body, .. } | Statement::TraceScope { body, .. } => {
                within(body)
            }
            _ => false,
        }
    }

    // A value is taken where a statement is sure to read it. A statement before that may read it
    // on one side of a choice, itself or through a deferred value, so it is declared before that one.
    fn declare_before_reads(output: &mut Vec<Statement>, eager: &HashSet<String>) {
        let deferred = |statement: &Statement| {
            matches!(statement, Statement::Variable(Variable::Declare { value: Expr::Call { function, .. }, .. })
                if matches!(&**function, Expr::Op(Op::Lazy)))
        };
        loop {
            let through: HashMap<String, HashSet<Dependency>> = output
                .iter()
                .filter(|statement| deferred(statement))
                .filter_map(|statement| match statement {
                    Statement::Variable(Variable::Declare { name, value, .. }) => Some((name.clone(), value.references())),
                    _ => None,
                })
                .collect();
            let reads = |statement: &Statement| {
                let mut found = code::references(std::slice::from_ref(statement));
                let mut pending: Vec<_> = found.iter().cloned().collect();
                while let Some(read) = pending.pop() {
                    if let Dependency::Variable(name) = &read
                        && let Some(more) = through.get(name)
                    {
                        pending.extend(more.iter().filter(|more| found.insert((*more).clone())).cloned());
                    }
                }
                found
            };
            let late = output.iter().enumerate().find_map(|(index, statement)| {
                let Statement::Variable(Variable::Declare { name, .. }) = statement else {
                    return None;
                };
                if !eager.contains(name) || deferred(statement) {
                    return None;
                }
                let own = Dependency::Variable(name.clone());
                output[..index]
                    .iter()
                    .position(|earlier| {
                        !deferred(earlier) && !matches!(earlier, Statement::Function(_)) && reads(earlier).contains(&own)
                    })
                    .map(|first| (index, first))
            });
            let Some((index, mut first)) = late else { break };
            // a choice keeps the name it assigns directly above it
            if first > 0
                && matches!(&output[first], Statement::If { .. })
                && matches!(
                    &output[first - 1],
                    Statement::Variable(Variable::Declare {
                        value: Expr::Null,
                        mutable: true,
                        ..
                    })
                )
            {
                first -= 1;
            }
            let declaration = output.remove(index);
            output.insert(first, declaration);
        }
    }

    // A pure deferred read used entirely within one pure expression needs no
    // memoization: no intervening operation can change its value. Keep caches
    // across statements, callbacks, loops, or effects.
    fn inline_local_reads(body: &mut Vec<Statement>) {
        let candidates: HashMap<String, Expr> = body
            .iter()
            .filter_map(|s| {
                if let Statement::Variable(Variable::Declare {
                    name,
                    value: Expr::Call { function, args, .. },
                    ..
                }) = s
                    && matches!(&**function, Expr::Op(Op::Lazy))
                    && let [Expr::Lambda { parameters, value }] = args.as_slice()
                    && parameters.is_empty()
                {
                    Some((name.clone(), (**value).clone()))
                } else {
                    None
                }
            })
            .collect();
        fn pure(value: &Expr, candidates: &HashMap<String, Expr>, seen: &mut HashSet<String>) -> bool {
            match value {
                Expr::Name(_) | Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
                Expr::Call {
                    function,
                    args,
                    keywords,
                } => {
                    let Some(name) = function.called() else {
                        return false;
                    };
                    if let Some(value) = candidates.get(name) {
                        if !args.is_empty() || !keywords.is_empty() || !seen.insert(name.to_owned()) {
                            return false;
                        }
                        let result = pure(value, candidates, seen);
                        seen.remove(name);
                        return result;
                    }
                    matches!(
                        function.as_op(),
                        Some(
                            Op::Num
                                | Op::Index
                                | Op::Equal
                                | Op::Boolean
                                | Op::Arithmetic
                                | Op::Len
                                | Op::Text
                                | Op::Trim
                                | Op::Float
                                | Op::Value
                        )
                    ) && args
                        .iter()
                        .chain(keywords.iter().map(|(_, v)| v))
                        .all(|v| pure(v, candidates, seen))
                }
                Expr::Member(value, _) | Expr::Unary { value, .. } | Expr::Read { value, .. } => pure(value, candidates, seen),
                Expr::Binary { left, right, .. } | Expr::Index(left, right) | Expr::Identity(left, right) => {
                    pure(left, candidates, seen) && pure(right, candidates, seen)
                }
                Expr::Conditional { condition, yes, no } => {
                    pure(condition, candidates, seen) && pure(yes, candidates, seen) && pure(no, candidates, seen)
                }
                Expr::Object(fields) => fields.iter().all(|(_, v)| pure(v, candidates, seen)),
                Expr::Array(items) => items.iter().all(|v| pure(v, candidates, seen)),
                _ => false,
            }
        }
        let mut removable = HashSet::new();
        let mut ordered: Vec<_> = candidates.iter().collect();
        ordered.sort_by(|a, b| a.0.cmp(b.0));
        for (name, initializer) in ordered {
            if !pure(initializer, &candidates, &mut HashSet::new()) {
                continue;
            }
            let uses: Vec<_> = body
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    !matches!(s, Statement::Variable(Variable::Declare { name: n, .. }) if n == name)
                        && code::references(std::slice::from_ref(*s)).contains(&Dependency::Variable(name.clone()))
                })
                .map(|(i, _)| i)
                .collect();
            let [index] = uses.as_slice() else {
                continue;
            };
            let value = match &mut body[*index] {
                Statement::Variable(Variable::Declare { value, .. }) | Statement::Return(value) => value,
                _ => continue,
            };
            if !pure(value, &candidates, &mut HashSet::new()) {
                continue;
            }
            code::rewrite_expr(value, &mut |value| {
                if matches!(value, Expr::Call { function, args, keywords } if args.is_empty() && keywords.is_empty() && matches!(&**function, Expr::Name(n) if n == name))
                {
                    *value = initializer.clone();
                }
            });
            removable.insert(name.clone());
        }
        body.retain(|s| !matches!(s, Statement::Variable(Variable::Declare { name, .. }) if removable.contains(name)));
    }

    fn carries(kind: &Type) -> bool {
        match kind {
            Type::Product(step) => step.bundled(),
            Type::Optional(inner) => carries(inner),
            _ => false,
        }
    }
    fn assign_value(name: &str, value: Expr) -> Vec<Statement> {
        match value {
            Expr::Conditional { condition, yes, no } => vec![Statement::If {
                condition: *condition,
                then_body: assign_value(name, *yes),
                else_body: assign_value(name, *no),
            }],
            value => vec![Statement::Variable(Variable::Assign {
                name: name.into(),
                value,
            })],
        }
    }
    // The statements that use a value on the paths where it is not null. A value that is
    // never null, or null down both sides of a choice, has no such form.
    fn where_present(value: &Expr, used: &impl Fn(Expr) -> Statement) -> Option<Vec<Statement>> {
        fn nullable(value: &Expr) -> bool {
            match value {
                Expr::Null => true,
                Expr::Conditional { yes, no, .. } => nullable(yes) || nullable(no),
                _ => false,
            }
        }
        fn paths(value: &Expr, used: &impl Fn(Expr) -> Statement) -> Option<Vec<Statement>> {
            Some(match value {
                Expr::Null => vec![],
                Expr::Conditional { condition, yes, no } => {
                    let then_body = paths(yes, used)?;
                    let else_body = paths(no, used)?;
                    match (then_body.is_empty(), else_body.is_empty()) {
                        (true, true) => return None,
                        (true, false) => vec![Statement::If {
                            condition: negated((**condition).clone()),
                            then_body: else_body,
                            else_body: vec![],
                        }],
                        _ => vec![Statement::If {
                            condition: (**condition).clone(),
                            then_body,
                            else_body,
                        }],
                    }
                }
                value => vec![used(value.clone())],
            })
        }
        if matches!(value, Expr::Null) {
            return Some(vec![]);
        }
        if !matches!(value, Expr::Conditional { .. }) || !nullable(value) {
            return None;
        }
        paths(value, used)
    }
    fn negated(value: Expr) -> Expr {
        match value {
            Expr::Unary { op: UnaryOp::Not, value } => *value,
            Expr::Binary {
                left,
                op: BinOp::Eq,
                right,
            } => left.binary(BinOp::Ne, *right),
            Expr::Binary {
                left,
                op: BinOp::Ne,
                right,
            } => left.binary(BinOp::Eq, *right),
            value => value.not(),
        }
    }
    // Move a cached initializer to its first guaranteed evaluation, without
    // crossing an earlier fallible operation or an unselected branch.
    fn materialize(value: &Expr, env: &mut Environment, output: &mut Vec<Statement>, lang: ScorerLang) {
        fn first(value: &Expr, env: &Environment, lang: ScorerLang) -> Result<Option<String>, ()> {
            if let Expr::Call { function, args, .. } = value
                && args.is_empty()
                && let Some(name) = function.called()
                && env.pending.contains_key(name)
                && !env.captured.contains(name)
            {
                return Ok(Some(name.to_owned()));
            }
            let children: Vec<&Expr> = match value {
                Expr::Call { args, keywords, .. } => args.iter().chain(keywords.iter().map(|(_, v)| v)).collect(),
                Expr::Object(fields) => fields.iter().map(|(_, v)| v).collect(),
                Expr::Array(items) => items.iter().collect(),
                Expr::Binary {
                    left,
                    op: BinOp::And | BinOp::Or,
                    ..
                } => vec![left],
                Expr::Binary { left, right, .. } | Expr::Index(left, right) | Expr::Identity(left, right) => vec![left, right],
                Expr::Conditional { condition, .. } => vec![condition],
                Expr::Unary { value, .. } | Expr::Read { value, .. } => vec![value],
                _ => vec![],
            };
            for child in children {
                if let Some(name) = first(child, env, lang)? {
                    return Ok(Some(name));
                }
            }
            if infallible(value, env, lang) { Ok(None) } else { Err(()) }
        }
        while let Ok(Some(name)) = first(value, env, lang) {
            let Some(index) = output
                .iter()
                .position(|s| matches!(s,Statement::Variable(Variable::Declare{name:n,..}) if n==&name))
            else {
                break;
            };
            let initializer = env.pending.remove(&name).unwrap();
            materialize(&initializer, env, output, lang);
            let (initializer, kind) = expression(initializer, env, lang);
            let index = output
                .iter()
                .position(|s| matches!(s, Statement::Variable(Variable::Declare { name: n, .. }) if n == &name))
                .unwrap_or(index);
            output.remove(index);
            output.push(Statement::Variable(Variable::constant(&name, initializer)));
            env.names.insert(name.clone(), kind);
            env.eager.insert(name);
        }
    }
    fn constants(value: Expr, env: &Environment, lang: ScorerLang) -> Expr {
        match value {
            Expr::Call {
                ref function, ref args, ..
            } if matches!(&**function, Expr::Op(Op::Lazy)) => {
                if let Some(Expr::Lambda { value: inner, .. }) = args.first()
                    && infallible(inner, env, lang)
                {
                    return constants((**inner).clone(), env, lang);
                }
                value
            }
            Expr::Array(items) => Expr::Array(items.into_iter().map(|v| constants(v, env, lang)).collect()),
            Expr::Object(fields) => Expr::Object(fields.into_iter().map(|(k, v)| (k, constants(v, env, lang))).collect()),
            value => value,
        }
    }
    fn materialized(kind: &Type) -> bool {
        match kind {
            Type::Unknown | Type::Deferred(_) | Type::Span(..) | Type::Product(_) => false,
            Type::List(kind) | Type::Rest(kind) => materialized(kind),
            Type::Optional(kind) => materialized(kind),
            Type::Array(items) => items.iter().all(materialized),
            Type::Object(fields) => fields.values().all(materialized),
            _ => true,
        }
    }
    // Whether a value is sure to be computed without raising, so that nothing is lost by taking it
    // before it is read. A value that can raise is never taken on a path that does not read it.
    fn infallible(value: &Expr, env: &Environment, lang: ScorerLang) -> bool {
        let sure = |value: &Expr| infallible(value, env, lang);
        let kind = |value: &Expr| expression(value.clone(), env, lang).1;
        match value {
            Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
            Expr::Name(name) => env.names.contains_key(name),
            Expr::Array(items) => items.iter().all(sure),
            Expr::Object(fields) => fields.iter().all(|(_, v)| sure(v)),
            Expr::Template(items) => items.iter().all(sure),
            // a list spreads into its items
            Expr::Spread(spread) => sure(spread) && matches!(kind(spread), Type::Array(_) | Type::List(_)),
            Expr::Conditional { condition, yes, no } => sure(condition) && sure(yes) && sure(no),
            Expr::Binary {
                left,
                op: BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or,
                right,
            } => sure(left) && sure(right),
            Expr::Unary { op: UnaryOp::Not, value } => sure(value),
            // a float literal is a constant in either language, though TypeScript marks its kind
            Expr::Call { .. } if constant(value) => true,
            // and so is text written around a draw
            Expr::Call { .. } | Expr::Binary { op: BinOp::Add, .. } if drawn_text(value) => true,
            // strings join, and whole numbers within bounds stay whole numbers
            Expr::Binary {
                left,
                op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Rem,
                right,
            } => {
                sure(left)
                    && sure(right)
                    && match kind(value) {
                        Type::String => matches!((kind(left), kind(right)), (Type::String, Type::String)),
                        found @ Type::Integer(..) => safe(&found),
                        _ => false,
                    }
            }
            // a key the object is known to have, and a place the list is known to reach
            Expr::Index(target, index) => {
                sure(target)
                    && match (kind(target), &**index) {
                        (Type::Object(fields), Expr::String(key)) => fields.contains_key(key),
                        (Type::Array(items), Expr::Number(at)) => {
                            at.parse::<usize>().is_ok_and(|at| placed(&items, at).is_some())
                        }
                        _ => false,
                    }
            }
            Expr::Member(target, key) if key == "length" => {
                sure(target) && matches!(kind(target), Type::Array(_) | Type::List(_) | Type::String)
            }
            Expr::Call {
                function,
                args,
                keywords,
            } if keywords.is_empty() && function.called().is_some() => {
                let Some(name) = function.called() else { unreachable!() };
                let kinds: Vec<Type> = args.iter().map(&kind).collect();
                match (function.as_op(), name, args.as_slice()) {
                    // a draw held within written bounds is as sure as the draw, and so is any number
                    (Some(Op::Clamp), _, [held, low, high]) => {
                        matches!((written(low), written(high)), (Some(low), Some(high)) if low <= high)
                            && (sampled(held) || sure(held) && span(&kinds[0]).is_some())
                    }
                    // what these write out is a string, a boolean or a number both languages hold
                    (Some(Op::Text), _, [written]) => {
                        sure(written) && (matches!(kinds[0], Type::String | Type::Bool) || safe(&kinds[0]))
                    }
                    (None, "str" | "String" | "len", [written]) => sure(written),
                    (Some(Op::Floor) | Some(Op::Ceil) | Some(Op::Round), _, [number]) => sure(number) && safe(&kinds[0]),
                    // arithmetic that is known to stay within bounds
                    (Some(Op::Arithmetic), _, [_, left, right]) => sure(left) && sure(right) && span(&kind(value)).is_some(),
                    (None, "checked_number", [Expr::Binary { left, right, .. }]) => {
                        sure(left) && sure(right) && span(&kind(value)).is_some()
                    }
                    (None, "trace_of" | "traceOf", _) => true,
                    // a value still waiting to be read is as sure as what it computes
                    (_, name, []) if env.pending.contains_key(name) => sure(&env.pending[name]),
                    // a provider helper says which of its calls cannot raise
                    _ => match facts(env, name, args, &kinds) {
                        Some((helper, facts)) => {
                            let given = env.counts.called(name, args).map(|(_, given)| given).unwrap_or_default();
                            helper.sure.is_some_and(|sure| sure(&facts)) && given.iter().all(sure)
                        }
                        None => sampled(value),
                    },
                }
            }
            _ => sampled(value),
        }
    }
    // the number a literal writes, under TypeScript's mark for a float or not
    fn written(value: &Expr) -> Option<f64> {
        match value {
            Expr::Number(number) => number.parse().ok().filter(|number: &f64| number.is_finite()),
            Expr::Call { function, args, .. } if matches!(&**function, Expr::Op(Op::Float)) => match args.as_slice() {
                [value] => written(value),
                _ => None,
            },
            _ => None,
        }
    }
    // text joined from written pieces and draws
    fn drawn_text(value: &Expr) -> bool {
        match value {
            Expr::String(_) => true,
            Expr::Call {
                function,
                args,
                keywords,
            } => {
                // a draw of text is text already
                keywords.is_empty()
                    && match &**function {
                        Expr::Op(Op::Text) => matches!(args.as_slice(), [value] if sampled(value)),
                        Expr::Op(Op::RandomText | Op::Uuid) => sampled(value),
                        _ => false,
                    }
            }
            Expr::Binary {
                left,
                op: BinOp::Add,
                right,
            } => drawn_text(left) && drawn_text(right),
            _ => false,
        }
    }
    fn constant(value: &Expr) -> bool {
        match value {
            Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null => true,
            Expr::Array(items) => items.iter().all(constant),
            Expr::Object(fields) => fields.iter().all(|(_, value)| constant(value)),
            Expr::Call { function, args, .. } => matches!(&**function, Expr::Op(Op::Float)) && args.iter().all(constant),
            _ => false,
        }
    }
    // A draw from constant parameters cannot fail, so nothing is lost by taking it where it is declared.
    fn sampled(value: &Expr) -> bool {
        let Expr::Call { function, args, .. } = value else {
            return false;
        };
        // the random source is read by name, and through the context once the agent has one
        let random = |value: &Expr| {
            matches!(value, Expr::Name(name) if name == "random_source" || name == "randomSource")
                || matches!(value, Expr::Member(target, field) if field == "random" && matches!(&**target, Expr::Name(name) if name == "context"))
        };
        let options = |value: &Expr| {
            matches!(value, Expr::Array(items) if items.iter().all(|item| {
                matches!(item, Expr::Call { function, args, .. }
                    if matches!(&**function, Expr::Op(Op::Lazy))
                        && matches!(args.as_slice(), [Expr::Lambda { parameters, value }] if parameters.is_empty() && constant(value)))
            }))
        };
        match (function.as_op(), args.as_slice()) {
            (
                Some(Op::Chance) | Some(Op::Range) | Some(Op::Uuid) | Some(Op::Sample) | Some(Op::RandomText) | Some(Op::Pick),
                args,
            ) => args.iter().all(|arg| constant(arg) || random(arg)),
            (Some(Op::Weighted), [weights, choices, source]) => constant(weights) && options(choices) && random(source),
            (Some(Op::Select), [pick, choices]) => sampled(pick) && options(choices),
            _ => false,
        }
    }
    fn expression(value: Expr, env: &Environment, lang: ScorerLang) -> (Expr, Type) {
        let unknown = Type::Unknown;
        match value {
            Expr::Name(name) => {
                let t = env.names.get(&name).cloned().unwrap_or(unknown);
                (Expr::Name(name), t)
            }
            Expr::Op(op) => (Expr::Op(op), unknown),
            Expr::Hole => (Expr::Hole, unknown),
            Expr::String(v) => (Expr::String(v), Type::String),
            Expr::Bool(v) => (Expr::Bool(v), Type::Bool),
            Expr::Null => (Expr::Null, Type::Null),
            Expr::Number(v) => {
                let t = (v.parse::<i128>().map(|v| Type::Integer(v, v)))
                    .or_else(|_| v.parse::<f64>().map(|v| Type::Real(v, v)))
                    .unwrap_or(Type::Number);
                (Expr::Number(v), t)
            }
            Expr::Read { dependency, value } => {
                if let Dependency::Field(frame, key) = &dependency {
                    if let Some(v) = env.fields.get(&(frame.clone(), key.clone())) {
                        return v.clone();
                    }
                    if key == "output"
                        && let Some(v) = env.outputs.get(frame)
                    {
                        return v.clone();
                    }
                }
                expression(*value, env, lang)
            }
            Expr::Call {
                function,
                args,
                keywords,
            } => {
                let callee = function.called().map(str::to_owned);
                let op = function.as_op();
                fn unwrapped(value: &Expr) -> &Expr {
                    if let Expr::Read { value, .. } = value {
                        unwrapped(value)
                    } else {
                        value
                    }
                }
                // a step that already ran is read through the values it produced
                if function.as_op() == Some(Op::At)
                    && args.len() == 2
                    && let Expr::Call {
                        function,
                        args: children,
                        ..
                    } = unwrapped(&args[0])
                    && let Expr::Lambda { parameters, value } = &args[1]
                    && matches!(&**function, Expr::Op(Op::Child))
                    && let Some(Expr::String(key)) = children.get(1)
                    && let Some(parameter) = parameters.first()
                    && !matches!(unwrapped(value), Expr::Member(..))
                {
                    let mut local = env.clone();
                    let mut known = false;
                    for ((frame, field), found) in &env.fields {
                        if frame == key {
                            local.fields.insert((parameter.name.clone(), field.clone()), found.clone());
                            known = true;
                        }
                    }
                    if let Some(found) = env.outputs.get(key) {
                        local.outputs.insert(parameter.name.clone(), found.clone());
                        known = true;
                    }
                    if known {
                        let (result, kind) = expression((**value).clone(), &local, lang);
                        let leaks = result.references().iter().any(|dependency| match dependency {
                            Dependency::Variable(name) | Dependency::Field(name, _) | Dependency::Child(name, _) => {
                                name == &parameter.name
                            }
                        });
                        if !leaks {
                            return (result, kind);
                        }
                    }
                }
                if function.as_op() == Some(Op::At)
                    && args.len() == 2
                    && let Expr::Call {
                        function,
                        args: children,
                        ..
                    } = unwrapped(&args[0])
                    && let Expr::Lambda { parameters, value } = &args[1]
                    && matches!(&**function, Expr::Op(Op::Child))
                    && let Some(Expr::String(key)) = children.get(1)
                    && let Some(parameter) = parameters.first()
                    && let Expr::Member(target, field) = unwrapped(value)
                    && matches!(&**target, Expr::Name(n) if n == &parameter.name)
                {
                    if let Some(result) = env.fields.get(&(key.clone(), field.clone())) {
                        return result.clone();
                    }
                    if field == "output"
                        && let Some(result) = env.outputs.get(key)
                    {
                        return result.clone();
                    }
                }
                let evaluated = args.into_iter().map(|arg| expression(arg, env, lang)).collect::<Vec<_>>();
                let kinds = evaluated.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>();
                let args = evaluated.into_iter().map(|(v, _)| v).collect::<Vec<_>>();
                let keywords = keywords.into_iter().map(|(k, v)| (k, expression(v, env, lang).0)).collect();
                let function = expression(*function, env, lang).0;
                let call = Expr::Call {
                    function: Box::new(function),
                    args: args.clone(),
                    keywords,
                };
                if let Some(name) = callee {
                    if env.eager.contains(&name) && args.is_empty() {
                        return (name.clone().into(), env.names.get(&name).cloned().unwrap_or(unknown));
                    }
                    if args.is_empty()
                        && let Some(Type::Deferred(kind)) = env.names.get(&name)
                    {
                        return (call, (**kind).clone());
                    }
                    match (op, args.as_slice(), kinds.as_slice()) {
                        (Some(Op::Lazy), [Expr::Lambda { value, .. }], _) => {
                            return (call, Type::Deferred(Box::new(expression((**value).clone(), env, lang).1)));
                        }
                        (Some(Op::Value), [value], [kind]) if materialized(kind) => return (value.clone(), kind.clone()),
                        (Some(Op::Value), [value], _) => {
                            // every item of a resolved literal is evaluated, so none needs deferring
                            fn plain(value: Expr) -> Expr {
                                match value {
                                    Expr::Array(items) => Expr::Array(
                                        items
                                            .into_iter()
                                            .map(|item| match item {
                                                Expr::Call { function, mut args, .. }
                                                    if matches!(&*function, Expr::Op(Op::Lazy))
                                                        && matches!(args.as_slice(), [Expr::Lambda { parameters, .. }] if parameters.is_empty()) =>
                                                {
                                                    match args.remove(0) {
                                                        Expr::Lambda { value, .. } => plain(*value),
                                                        other => other,
                                                    }
                                                }
                                                other => plain(other),
                                            })
                                            .collect(),
                                    ),
                                    Expr::Object(fields) => {
                                        Expr::Object(fields.into_iter().map(|(key, value)| (key, plain(value))).collect())
                                    }
                                    other => other,
                                }
                            }
                            let value = constants(plain(value.clone()), env, lang);
                            let (value, kind) = expression(value, env, lang);
                            if materialized(&kind) {
                                return (value, kind);
                            }
                            return (Expr::op(Op::Value, vec![value]), normalized(&kind));
                        }
                        // python checks the needle first, so watch the draw order
                        (Some(Op::Contains), [target, needle], [Type::String, Type::String])
                            if lang == ScorerLang::Typescript || matches!(needle, Expr::String(_)) =>
                        {
                            return (Expr::Contains(Box::new(needle.clone()), Box::new(target.clone())), Type::Bool);
                        }
                        (Some(Op::StartsWith | Op::EndsWith), [text, part], [Type::String, Type::String]) => {
                            let method = match (op, lang) {
                                (Some(Op::StartsWith), ScorerLang::Python) => "startswith",
                                (Some(Op::StartsWith), _) => "startsWith",
                                (_, ScorerLang::Python) => "endswith",
                                _ => "endsWith",
                            };
                            return (Expr::call(text.clone().member(method), vec![part.clone()]), Type::Bool);
                        }
                        (Some(Op::Contains | Op::StartsWith | Op::EndsWith), _, _) => return (call, Type::Bool),
                        (Some(Op::Boolean), [value], [Type::Bool]) => return (value.clone(), Type::Bool),
                        (Some(Op::Boolean), _, _) | (Some(Op::Equal), _, _) | (Some(Op::Chance), _, _) => {
                            if op == Some(Op::Equal) && args.len() == 2 && compatible(&kinds[0], &kinds[1]) {
                                return (args[0].clone().binary(BinOp::Eq, args[1].clone()), Type::Bool);
                            }
                            return (call, Type::Bool);
                        }
                        (Some(Op::Num), [value], [kind @ (Type::Integer(..) | Type::Real(..) | Type::Number)]) => {
                            return (value.clone(), kind.clone());
                        }
                        (Some(Op::Count), [value], [kind @ Type::Integer(min, max)])
                            if *min >= 0 && *max <= 9_007_199_254_740_991 =>
                        {
                            return (value.clone(), kind.clone());
                        }
                        (Some(Op::Text), [value], [Type::String]) => return (value.clone(), Type::String),
                        (Some(Op::Text), [value], [Type::Integer(min, max)])
                            if *min >= -9_007_199_254_740_991 && *max <= 9_007_199_254_740_991 =>
                        {
                            return (
                                Expr::call(if lang == ScorerLang::Python { "str" } else { "String" }, vec![value.clone()]),
                                Type::String,
                            );
                        }
                        // a list is already a list
                        (Some(Op::Array), [value], [kind @ (Type::Array(_) | Type::List(_))]) if materialized(kind) => {
                            return (value.clone(), kind.clone());
                        }
                        // an item of a list written as one spread is an item of what was spread
                        (Some(Op::Index), [Expr::Array(items), index], [Type::Array(_) | Type::List(_), _])
                            if matches!(items.as_slice(), [Expr::Spread(_)]) =>
                        {
                            let Some(Expr::Spread(spread)) = items.first() else {
                                unreachable!()
                            };
                            return expression(Expr::op(Op::Index, vec![(**spread).clone(), index.clone()]), env, lang);
                        }
                        // a key of an object written out is what was written under it
                        (Some(Op::Index), [Expr::Object(fields), Expr::String(key)], [Type::Object(kinds), _])
                            if fields.iter().filter(|(found, _)| found == key).count() == 1
                                && fields.iter().all(|(_, value)| steady(value))
                                && kinds.get(key).is_some_and(materialized) =>
                        {
                            let (_, value) = fields.iter().find(|(found, _)| found == key).unwrap();
                            return (value.clone(), kinds[key].clone());
                        }
                        (Some(Op::Index), [value, Expr::String(key)], [Type::Optional(kind), _]) => {
                            if let Type::Object(fields) = &**kind
                                && fields.get(key).is_some_and(materialized)
                            {
                                return (value.clone().index(Expr::string(key)), fields[key].clone());
                            }
                        }
                        (Some(Op::Index), [value, Expr::String(key)], [Type::Object(fields), _])
                            if fields.get(key).is_some_and(materialized) =>
                        {
                            return (value.clone().index(Expr::string(key)), fields[key].clone());
                        }
                        (Some(Op::Index), [value, Expr::Number(index)], [Type::Array(items), _]) => {
                            if let Ok(i) = index.parse::<usize>()
                                && let Some(kind) = placed(items, i)
                                && materialized(kind)
                            {
                                return (value.clone().index(Expr::number(i)), kind.clone());
                            }
                        }
                        (Some(Op::Len), [value], [Type::String]) => {
                            return (
                                if lang == ScorerLang::Python {
                                    Expr::call("len", vec![value.clone()])
                                } else {
                                    Expr::call(Expr::from("Array").member("from"), vec![value.clone()]).member("length")
                                },
                                Type::Integer(0, 9_007_199_254_740_991),
                            );
                        }
                        (Some(Op::Len), [value], [Type::List(_)]) => {
                            return (
                                if lang == ScorerLang::Python {
                                    Expr::call("len", vec![value.clone()])
                                } else {
                                    value.clone().member("length")
                                },
                                Type::Integer(0, 9_007_199_254_740_991),
                            );
                        }
                        (Some(Op::Len), [value], [Type::Array(items)])
                            if items.iter().all(materialized) && !items.iter().any(|item| matches!(item, Type::Rest(_))) =>
                        {
                            return (
                                if lang == ScorerLang::Python {
                                    Expr::call("len", vec![value.clone()])
                                } else {
                                    value.clone().member("length")
                                },
                                Type::Integer(items.len() as i128, items.len() as i128),
                            );
                        }
                        (Some(Op::Upper) | Some(Op::Lower), [value], [Type::String]) => {
                            return (
                                Expr::call(
                                    value.clone().member(match (op, lang) {
                                        (Some(Op::Upper), ScorerLang::Python) => "upper",
                                        (Some(Op::Upper), _) => "toUpperCase",
                                        (_, ScorerLang::Python) => "lower",
                                        _ => "toLowerCase",
                                    }),
                                    vec![],
                                ),
                                Type::String,
                            );
                        }
                        // typescript keeps float markers when arithmetic produces a whole number
                        (Some(Op::Arithmetic), [Expr::String(op), left, right], [_, a, b])
                            if lang == ScorerLang::Python
                                && matches!(a, Type::Number | Type::Real(..) | Type::Integer(..))
                                && matches!(b, Type::Number | Type::Real(..) | Type::Integer(..))
                                && (matches!(a, Type::Number | Type::Real(..))
                                    || matches!(b, Type::Number | Type::Real(..))) =>
                        {
                            let value = match op.as_str() {
                                "+" | "-" | "*" => Expr::call(
                                    "checked_number",
                                    vec![left.clone().binary(
                                        match op.as_str() {
                                            "+" => BinOp::Add,
                                            "-" => BinOp::Sub,
                                            _ => BinOp::Mul,
                                        },
                                        right.clone(),
                                    )],
                                ),
                                "%" => Expr::call("remainder", vec![left.clone(), right.clone()]),
                                _ => Expr::call("divide", vec![left.clone(), right.clone()]),
                            };
                            return (value, reach(op, a, b).unwrap_or(Type::Number));
                        }
                        (
                            Some(Op::Arithmetic),
                            [Expr::String(op), left, right],
                            [_, Type::Integer(a, b), Type::Integer(c, d)],
                        ) => {
                            let operator = match op.as_str() {
                                "+" => BinOp::Add,
                                "-" => BinOp::Sub,
                                "*" => BinOp::Mul,
                                "%" => BinOp::Rem,
                                _ => BinOp::Div,
                            };
                            let bounds = bounds(operator, *a, *b, *c, *d);
                            if let Some((min, max)) = bounds
                                && min >= -9_007_199_254_740_991
                                && max <= 9_007_199_254_740_991
                                && *a >= -9_007_199_254_740_991
                                && *b <= 9_007_199_254_740_991
                                && *c >= -9_007_199_254_740_991
                                && *d <= 9_007_199_254_740_991
                            {
                                return (
                                    left.clone().binary(
                                        match op.as_str() {
                                            "+" => BinOp::Add,
                                            "-" => BinOp::Sub,
                                            "*" => BinOp::Mul,
                                            _ => BinOp::Rem,
                                        },
                                        right.clone(),
                                    ),
                                    Type::Integer(min, max),
                                );
                            }
                        }
                        (Some(Op::Index), _, [Type::List(kind), _]) => return (call, (**kind).clone()),
                        (Some(Op::Index), _, [Type::Object(entries), _])
                            if !entries.is_empty() && entries.values().all(|v| matches!(v, Type::String)) =>
                        {
                            return (call, Type::String);
                        }
                        // a table of entries written alike gives one of them, whichever key it is read by
                        (Some(Op::Index), _, [Type::Object(entries), _])
                            if !entries.is_empty()
                                && entries.values().all(|entry| {
                                    let (Type::Object(entry), Some(Type::Object(first))) = (entry, entries.values().next())
                                    else {
                                        return false;
                                    };
                                    materialized(&Type::Object(entry.clone()))
                                        && entry.len() == first.len()
                                        && entry.keys().all(|key| first.contains_key(key))
                                }) =>
                        {
                            let entry = entries.values().cloned().reduce(join).unwrap_or(Type::Value);
                            return (call, entry);
                        }
                        (Some(Op::Len), [Expr::Map { iterable, .. }], _) => {
                            return expression(Expr::op(Op::Len, vec![(**iterable).clone()]), env, lang);
                        }
                        (Some(Op::Slice), [value, start, end], [kind @ Type::List(_), _, _])
                            if matches!(start, Expr::Null) && matches!(end, Expr::Null) =>
                        {
                            return (value.clone(), kind.clone());
                        }
                        (Some(Op::Slice), _, [kind @ Type::List(_), ..]) => return (call, kind.clone()),
                        // a step that ran here and carries the steps inside it is read by its result
                        (Some(Op::Child), [Expr::Name(_), Expr::String(key)], [Type::Span(..), _])
                            if env.steps.get(key).is_some_and(carries)
                                && env.names.contains_key(&label(env, key, "output", lang)) =>
                        {
                            return (Expr::Name(label(env, key, "output", lang)), env.steps[key].clone());
                        }
                        (Some(Op::Child), [scope, Expr::String(key)], [Type::Product(step), _]) => {
                            if let Some((field, kind)) = step.children.get(key) {
                                return (scope.clone().index(Expr::string(field)), kind.clone());
                            }
                        }
                        (Some(Op::Child), [scope, Expr::String(key)], [Type::Span(_, children), _]) => {
                            if let Some(kind) = children.get(key) {
                                // TypeScript holds a child that has not run yet as a function, so the helper reads it
                                if lang == ScorerLang::Typescript {
                                    let value = if matches!(kind, Type::Optional(_)) {
                                        call
                                    } else {
                                        Expr::Required(Box::new(call))
                                    };
                                    return (value, kind.clone());
                                }
                                let children = scope.clone().member("children");
                                let value = if matches!(kind, Type::Optional(_)) {
                                    if lang == ScorerLang::Python {
                                        Expr::call(children.member("get"), vec![Expr::string(key)])
                                    } else {
                                        Expr::Conditional {
                                            condition: Box::new(
                                                children
                                                    .clone()
                                                    .index(Expr::string(key))
                                                    .binary(BinOp::Eq, Expr::from("undefined")),
                                            ),
                                            yes: Box::new(Expr::Null),
                                            no: Box::new(children.index(Expr::string(key))),
                                        }
                                    }
                                } else {
                                    children.index(Expr::string(key))
                                };
                                return (value, kind.clone());
                            }
                        }
                        (Some(Op::At), [scope, Expr::Lambda { parameters, value }], [kind, _]) => {
                            if let Expr::Call { function, args, .. } = scope
                                && matches!(&**function, Expr::Op(Op::Child))
                                && let Some(Expr::String(key)) = args.get(1)
                                && let Some(result) = env.outputs.get(key)
                                && let Some(parameter) = parameters.first()
                                && matches!(&**value, Expr::Member(target, field) if field == "output" && matches!(&**target, Expr::Name(n) if n == &parameter.name))
                            {
                                return result.clone();
                            }
                            let (span, optional) = match kind {
                                Type::Span(..) | Type::List(_) | Type::Product(_) => (kind.clone(), false),
                                Type::Optional(inner) if matches!(&**inner, Type::Span(..) | Type::Product(_)) => {
                                    ((**inner).clone(), true)
                                }
                                _ => (Type::Unknown, false),
                            };
                            if !matches!(span, Type::Unknown)
                                && let Some(parameter) = parameters.first()
                            {
                                let mut local = env.clone();
                                local.names.insert(parameter.name.clone(), span);
                                let (mut result, kind) = expression((**value).clone(), &local, lang);
                                code::rewrite_expr(&mut result, &mut |value| {
                                    if matches!(value, Expr::Name(name) if name == &parameter.name) {
                                        *value = scope.clone();
                                    }
                                });
                                if optional {
                                    return (
                                        Expr::Conditional {
                                            condition: Box::new(Expr::Identity(Box::new(scope.clone()), Box::new(Expr::Null))),
                                            yes: Box::new(Expr::Null),
                                            no: Box::new(result),
                                        },
                                        join(Type::Null, kind),
                                    );
                                }
                                return (result, kind);
                            }
                        }
                        _ => {}
                    }
                    // a provider helper says what its own call returns
                    if let Some((helper, facts)) = facts(env, &name, &args, &kinds)
                        && let Some(returns) = helper.returns
                    {
                        let kind = learned(&returns(&facts));
                        if !matches!(kind, Type::Unknown) {
                            return (call, kind);
                        }
                    }
                    let kind = match (op, name.as_str()) {
                        (Some(Op::Text), _)
                        | (Some(Op::Trim), _)
                        | (Some(Op::Upper), _)
                        | (Some(Op::Lower), _)
                        | (Some(Op::Replace), _)
                        | (Some(Op::Join), _)
                        | (Some(Op::Render), _)
                        | (Some(Op::Compose), _)
                        | (Some(Op::RandomText), _) => Type::String,
                        (Some(Op::Len), _) | (Some(Op::Count), _) | (Some(Op::Pick), _) => {
                            Type::Integer(0, 9_007_199_254_740_991)
                        }
                        (Some(Op::Value), _) => kinds.first().map(normalized).unwrap_or(Type::Value),
                        (Some(Op::Index), _) if kinds.first().is_some_and(materialized) => Type::Value,
                        (Some(Op::At), _) => Type::Value,
                        (Some(Op::Duration), _) => Type::Value,
                        // arithmetic on bounded numbers stays within bounds
                        (Some(Op::Arithmetic), _) => match (args.first(), kinds.as_slice()) {
                            (Some(Expr::String(op)), [_, a, b]) => reach(op, a, b).unwrap_or(Type::Number),
                            _ => Type::Number,
                        },
                        (None, "checked_number") => match args.as_slice() {
                            [Expr::Binary { left, op, right }] => {
                                let sign = match op {
                                    BinOp::Add => "+",
                                    BinOp::Sub => "-",
                                    BinOp::Mul => "*",
                                    _ => "",
                                };
                                let a = expression((**left).clone(), env, lang).1;
                                let b = expression((**right).clone(), env, lang).1;
                                reach(sign, &a, &b).unwrap_or(Type::Number)
                            }
                            _ => Type::Number,
                        },
                        (Some(Op::Floor), _) | (Some(Op::Ceil), _) | (Some(Op::Round), _) => match kinds.first() {
                            Some(kind) if safe(kind) => {
                                let (low, high) = span(kind).unwrap();
                                match op {
                                    Some(Op::Floor) => Type::Integer(low.floor() as i128, high.floor() as i128),
                                    Some(Op::Ceil) => Type::Integer(low.ceil() as i128, high.ceil() as i128),
                                    _ => Type::Integer(low.floor() as i128, high.ceil() as i128),
                                }
                            }
                            _ => env.returns.get(&name).cloned().unwrap_or(Type::Unknown),
                        },
                        (Some(Op::Clamp), _) => match args.as_slice() {
                            [_, low, high] => match (written(low), written(high)) {
                                (Some(low), Some(high)) if low <= high => Type::Real(low, high),
                                _ => Type::Number,
                            },
                            _ => Type::Number,
                        },
                        (None, "remainder")
                        | (None, "divide")
                        | (Some(Op::Sample), _)
                        | (Some(Op::Abs), _)
                        | (Some(Op::Extreme), _) => Type::Number,
                        (Some(Op::Uuid), _) | (None, "str") | (None, "String") => Type::String,
                        (Some(Op::Float), _) => match args.as_slice() {
                            [value] => written(value).map(|value| Type::Real(value, value)).unwrap_or(Type::Number),
                            _ => Type::Number,
                        },
                        // which trace of a run the agent is
                        (None, "trace_of") | (None, "traceOf") => Type::Integer(0, SAFE),
                        (None, "len") => Type::Integer(0, 9_007_199_254_740_991),
                        // these return what they were given, or resolve it first
                        (Some(Op::Slice), _) | (Some(Op::Array), _) if kinds.first().is_some_and(materialized) => Type::Value,
                        (Some(Op::Emissions), _) | (Some(Op::Firings), _) => Type::Value,
                        // a fold resolves what it returns
                        (Some(Op::Fold), _) => Type::Value,
                        (Some(Op::Range), _) => match args.as_slice() {
                            [Expr::Number(low), Expr::Number(high), Expr::Number(whole), ..] if whole == "1" => {
                                match (low.parse::<i128>(), high.parse::<i128>()) {
                                    (Ok(low), Ok(high)) => Type::Integer(low, high),
                                    _ => Type::Number,
                                }
                            }
                            [low, high, ..] => match (written(low), written(high)) {
                                (Some(low), Some(high)) if low <= high => Type::Real(low, high),
                                _ => Type::Number,
                            },
                            _ => Type::Number,
                        },
                        // a choice is whichever option it takes
                        (Some(Op::Select), _) | (Some(Op::Weighted), _) => {
                            let choices = args.get(1);
                            let mut kinds = Vec::new();
                            if let Some(Expr::Array(items)) = choices {
                                for item in items {
                                    if let Expr::Call { args, .. } = item
                                        && let [Expr::Lambda { value, .. }] = args.as_slice()
                                    {
                                        kinds.push(expression((**value).clone(), env, lang).1);
                                    }
                                }
                            }
                            let all = kinds.len();
                            match kinds.into_iter().reduce(join) {
                                Some(kind) if all > 0 && materialized(&kind) => kind,
                                _ => Type::Unknown,
                            }
                        }
                        (None, name) if env.counts.counts.contains(name) => Type::Integer(0, 9_007_199_254_740_991),
                        (None, name) if env.counts.plain.contains(name) => Type::Value,
                        (None, name)
                            if matches!(args.first(), Some(Expr::String(operation))
                            if env.counts.texts.iter().any(|(helper, known)| *helper == name && *known == operation.as_str())) =>
                        {
                            Type::String
                        }
                        _ => env.returns.get(&name).cloned().unwrap_or(Type::Unknown),
                    };
                    (call, kind)
                } else {
                    let method = match &call {
                        Expr::Call { function, .. } => match &**function {
                            Expr::Member(target, method) => {
                                Some((matches!(&**target, Expr::Name(name) if name == "context"), method.as_str()))
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    let kind = match method {
                        Some((_, "upper" | "lower" | "toUpperCase" | "toLowerCase")) => Type::String,
                        // the runtime tells the time of day as text, and how long the run has taken in seconds
                        Some((true, "now")) => Type::String,
                        Some((true, "elapsed")) => Type::Number,
                        _ => unknown,
                    };
                    (call, kind)
                }
            }
            Expr::Array(items) => {
                let items = items.into_iter().map(|v| expression(v, env, lang)).collect::<Vec<_>>();
                // a spread list of known length gives its items, one of any length stands for any number of them
                let mut kinds = Vec::new();
                for (value, kind) in &items {
                    match (value, kind) {
                        (Expr::Spread(_), Type::Array(spread)) => kinds.extend(spread.iter().cloned()),
                        (Expr::Spread(_), Type::List(item)) => kinds.push(Type::Rest(item.clone())),
                        (_, kind) => kinds.push(kind.clone()),
                    }
                }
                (Expr::Array(items.into_iter().map(|(v, _)| v).collect()), Type::Array(kinds))
            }
            Expr::Object(fields) => {
                let fields = fields
                    .into_iter()
                    .map(|(k, v)| (k, expression(v, env, lang)))
                    .collect::<Vec<_>>();
                (
                    Expr::Object(fields.iter().map(|(k, (v, _))| (k.clone(), v.clone())).collect()),
                    Type::Object(fields.into_iter().map(|(k, (_, t))| (k, t)).collect()),
                )
            }
            Expr::Binary { left, op, right } => {
                let (left, a) = expression(*left, env, lang);
                let (right, b) = expression(*right, env, lang);
                if op == BinOp::And && matches!(b, Type::Bool) && matches!(left, Expr::Bool(true)) {
                    return (right, Type::Bool);
                }
                if op == BinOp::Or && matches!(b, Type::Bool) && matches!(left, Expr::Bool(false)) {
                    return (right, Type::Bool);
                }
                if op == BinOp::Or && matches!(a, Type::Bool) && matches!(right, Expr::Bool(false)) {
                    return (left, Type::Bool);
                }
                if op == BinOp::And && matches!(a, Type::Bool) && matches!(right, Expr::Bool(true)) {
                    return (left, Type::Bool);
                }
                let t = match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                        Type::Bool
                    }
                    BinOp::Add if matches!((&a, &b), (Type::String, Type::String)) => Type::String,
                    _ => {
                        if let (Type::Integer(a, b), Type::Integer(c, d)) = (a, b) {
                            bounds(op, a, b, c, d).map(|(a, b)| Type::Integer(a, b)).unwrap_or(unknown)
                        } else {
                            unknown
                        }
                    }
                };
                (left.binary(op, right), t)
            }
            Expr::Unary { op, value } => {
                let (value, t) = expression(*value, env, lang);
                // a test that is turned around reads as the other test
                let compares = matches!(
                    value,
                    Expr::Binary {
                        op: BinOp::Eq | BinOp::Ne,
                        ..
                    }
                );
                if op == UnaryOp::Not && compares {
                    return (negated(value), Type::Bool);
                }
                (
                    Expr::Unary {
                        op,
                        value: Box::new(value),
                    },
                    if op == UnaryOp::Not { Type::Bool } else { t },
                )
            }
            Expr::Conditional { condition, yes, no } => {
                let (condition, _) = expression(*condition, env, lang);
                // a condition that is already decided leaves one side
                match condition {
                    Expr::Bool(true) => return expression(*yes, env, lang),
                    Expr::Bool(false) => return expression(*no, env, lang),
                    _ => {}
                }
                let (yes, a) = expression(*yes, env, lang);
                let (mut no, mut b) = expression(*no, env, lang);
                // a second test that is the first one turned around is already decided
                if let Expr::Conditional {
                    condition: second,
                    yes: taken,
                    ..
                } = &no
                    && steady(&condition)
                    && (format!("{:?}", negated(condition.clone())) == format!("{second:?}")
                        || format!("{condition:?}") == format!("{:?}", negated((**second).clone())))
                {
                    (no, b) = expression((**taken).clone(), env, lang);
                }
                (
                    Expr::Conditional {
                        condition: Box::new(condition),
                        yes: Box::new(yes),
                        no: Box::new(no),
                    },
                    join(a, b),
                )
            }
            Expr::Required(value) => {
                let (value, kind) = expression(*value, env, lang);
                let kind = if let Type::Optional(inner) = kind { *inner } else { kind };
                (Expr::Required(Box::new(value)), kind)
            }
            Expr::Member(value, key) => {
                let (value, t) = expression(*value, env, lang);
                if let Type::Product(step) = &t {
                    if !step.bundled() && key == "output" {
                        return (value, step.output.clone());
                    }
                    if step.bundled() {
                        return match step.fields.get(&key) {
                            Some(kind) => (value.index(Expr::string(export_name(&key))), kind.clone()),
                            None => (Expr::Null, Type::Null),
                        };
                    }
                }
                let t = match t {
                    Type::Object(fields) | Type::Span(fields, _) => fields.get(&key).cloned().unwrap_or(unknown),
                    // the length of a list or a string
                    _ if key == "length" => Type::Integer(0, 9_007_199_254_740_991),
                    // the seconds the run has taken
                    _ if key == "clock" && matches!(&value, Expr::Name(name) if name == "context") => Type::Number,
                    _ => unknown,
                };
                (value.member(key), t)
            }
            Expr::Index(value, index) => {
                let (value, t) = expression(*value, env, lang);
                let (index, _) = expression(*index, env, lang);
                let t = match (&t, &index) {
                    (Type::Object(fields), Expr::String(key)) => fields.get(key).cloned().unwrap_or(unknown),
                    (Type::Array(items), Expr::Number(at)) => (at.parse::<usize>().ok().and_then(|at| placed(items, at)))
                        .cloned()
                        .unwrap_or(unknown),
                    _ => unknown,
                };
                (value.index(index), t)
            }
            Expr::Lambda { parameters, value } => {
                let mut local = env.clone();
                for p in &parameters {
                    local.names.remove(&p.name);
                    local.eager.remove(&p.name);
                }
                let (value, _) = expression(*value, &local, lang);
                (
                    Expr::Lambda {
                        parameters,
                        value: Box::new(value),
                    },
                    unknown,
                )
            }
            Expr::Map { item, iterable, value } => {
                let (iterable, kind) = expression(*iterable, env, lang);
                let mut local = env.clone();
                if let Type::List(kind) = kind {
                    local.names.insert(item.clone(), *kind);
                }
                let (value, kind) = expression(*value, &local, lang);
                if matches!(&value, Expr::Name(name) if name == &item) {
                    return (iterable, Type::List(Box::new(kind)));
                }
                (
                    Expr::Map {
                        item,
                        iterable: Box::new(iterable),
                        value: Box::new(value),
                    },
                    unknown,
                )
            }
            Expr::Slice { value, start, end } => (
                Expr::Slice {
                    value: Box::new(expression(*value, env, lang).0),
                    start: start.map(|v| Box::new(expression(*v, env, lang).0)),
                    end: end.map(|v| Box::new(expression(*v, env, lang).0)),
                },
                unknown,
            ),
            Expr::Identity(a, b) => (
                Expr::Identity(Box::new(expression(*a, env, lang).0), Box::new(expression(*b, env, lang).0)),
                Type::Bool,
            ),
            Expr::Contains(a, b) => (
                Expr::Contains(Box::new(expression(*a, env, lang).0), Box::new(expression(*b, env, lang).0)),
                Type::Bool,
            ),
            Expr::Spread(value) => {
                let (value, kind) = expression(*value, env, lang);
                // spreading a list gives its items, and spreading other plain data gives plain items
                let kind = match kind {
                    Type::Array(_) | Type::List(_) if materialized(&kind) => kind,
                    kind if materialized(&kind) => Type::Value,
                    _ => unknown,
                };
                (Expr::Spread(Box::new(value)), kind)
            }
            Expr::Template(items) => {
                let items: Vec<_> = items.into_iter().map(|v| expression(v, env, lang).0).collect();
                if items.iter().all(|v| matches!(v, Expr::String(_))) {
                    return (
                        Expr::string(
                            items
                                .into_iter()
                                .map(|v| if let Expr::String(s) = v { s } else { unreachable!() })
                                .collect::<String>(),
                        ),
                        Type::String,
                    );
                }
                (Expr::Template(items), Type::String)
            }
            Expr::New { class, args } => {
                let kind = if class == "Span" {
                    Type::Span(HashMap::new(), HashMap::new())
                } else {
                    unknown
                };
                (
                    Expr::New {
                        class,
                        args: args.into_iter().map(|v| expression(v, env, lang).0).collect(),
                    },
                    kind,
                )
            }
        }
    }
    // the item a written list is sure to have at a place, which it is not past where any number of items begin
    fn placed(items: &[Type], at: usize) -> Option<&Type> {
        let sure = items
            .iter()
            .position(|item| matches!(item, Type::Rest(_)))
            .unwrap_or(items.len());
        items[..sure].get(at)
    }
    // one of the items a part of a written list stands for
    fn one(kind: Type) -> Type {
        match kind {
            Type::Rest(item) => *item,
            kind => kind,
        }
    }
    // the helper a call is to and what is known of each argument the function was called with
    fn facts<'a>(
        env: &'a Environment,
        name: &str,
        args: &[Expr],
        kinds: &[Type],
    ) -> Option<(&'a crate::mocking::Helper, Vec<crate::mocking::Known>)> {
        let (helper, given) = env.counts.called(name, args)?;
        let kinds: Vec<Type> = match (helper.operation, kinds.get(1)) {
            (Some(_), Some(Type::Array(kinds))) if kinds.len() == given.len() => kinds.clone(),
            (Some(_), _) => vec![Type::Unknown; given.len()],
            (None, _) => kinds.iter().take(given.len()).cloned().collect(),
        };
        Some((
            helper,
            given.iter().zip(&kinds).map(|(value, kind)| fact(value, kind)).collect(),
        ))
    }
    // whether a test gives the same answer however often it is made
    fn steady(value: &Expr) -> bool {
        let mut steady = true;
        code::rewrite_expr(&mut value.clone(), &mut |found| {
            if let Expr::Call { function, args, .. } = found {
                steady &= match &**function {
                    Expr::Op(op) => {
                        args.is_empty() || matches!(op, Op::Equal | Op::Boolean | Op::Num | Op::Index | Op::Text | Op::Len)
                    }
                    Expr::Name(_) => args.is_empty(),
                    _ => false,
                };
            }
            steady &= !matches!(found, Expr::New { .. } | Expr::Lambda { .. });
        });
        steady
    }
    // the bounds of arithmetic on two bounded numbers, when the result is sure to be a number both languages hold
    fn reach(op: &str, a: &Type, b: &Type) -> Option<Type> {
        if !safe(a) || !safe(b) {
            return None;
        }
        let ((a, b), (c, d)) = (span(a)?, span(b)?);
        let (low, high) = match op {
            "+" => (a + c, b + d),
            "-" => (a - d, b - c),
            "*" => {
                let ends = [a * c, a * d, b * c, b * d];
                (
                    ends.iter().copied().fold(f64::INFINITY, f64::min),
                    ends.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                )
            }
            "/" if c > 0.0 || d < 0.0 => {
                let ends = [a / c, a / d, b / c, b / d];
                (
                    ends.iter().copied().fold(f64::INFINITY, f64::min),
                    ends.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                )
            }
            _ => return None,
        };
        let kind = Type::Real(low, high);
        safe(&kind).then_some(kind)
    }
    fn bounds(op: BinOp, a: i128, b: i128, c: i128, d: i128) -> Option<(i128, i128)> {
        match op {
            BinOp::Add => a.checked_add(c).zip(b.checked_add(d)),
            BinOp::Sub => a.checked_sub(d).zip(b.checked_sub(c)),
            BinOp::Mul => {
                let values = [a.checked_mul(c)?, a.checked_mul(d)?, b.checked_mul(c)?, b.checked_mul(d)?];
                Some((*values.iter().min()?, *values.iter().max()?))
            }
            BinOp::Rem if a >= 0 && c > 0 => Some((0, d - 1)),
            _ => None,
        }
    }
    fn compatible(a: &Type, b: &Type) -> bool {
        if let Type::Optional(inner) = a {
            return compatible(inner, b) && compatible(&Type::Null, b);
        }
        if let Type::Optional(inner) = b {
            return compatible(a, inner) && compatible(a, &Type::Null);
        }

        matches!(
            (a, b),
            (Type::Bool, Type::Bool)
                | (Type::String, Type::String)
                | (
                    Type::Integer(..) | Type::Real(..) | Type::Number,
                    Type::Integer(..) | Type::Real(..) | Type::Number
                )
                | (Type::Null, Type::Null)
        ) || matches!(a, Type::Null)
            && matches!(
                b,
                Type::Bool | Type::String | Type::Integer(..) | Type::Real(..) | Type::Number
            )
            || matches!(b, Type::Null)
                && matches!(
                    a,
                    Type::Bool | Type::String | Type::Integer(..) | Type::Real(..) | Type::Number
                )
    }
    fn normalized(t: &Type) -> Type {
        match t {
            Type::Unknown => Type::Value,
            Type::Optional(t) => Type::Optional(Box::new(normalized(t))),
            Type::Deferred(t) => normalized(t),
            Type::Rest(t) => Type::Rest(Box::new(normalized(t))),
            Type::Array(v) => Type::Array(v.iter().map(normalized).collect()),
            Type::Object(v) => Type::Object(v.iter().map(|(k, v)| (k.clone(), normalized(v))).collect()),
            t => t.clone(),
        }
    }
    fn join(a: Type, b: Type) -> Type {
        match (a, b) {
            (Type::Span(a, ac), Type::Span(b, bc)) => {
                fn merge(mut a: HashMap<String, Type>, mut b: HashMap<String, Type>) -> HashMap<String, Type> {
                    let keys: HashSet<_> = a.keys().chain(b.keys()).cloned().collect();
                    keys.into_iter()
                        .map(|key| {
                            let kind = join(a.remove(&key).unwrap_or(Type::Null), b.remove(&key).unwrap_or(Type::Null));
                            (key, kind)
                        })
                        .collect()
                }
                Type::Span(merge(a, b), merge(ac, bc))
            }
            (Type::Null, b @ Type::Optional(_)) | (b @ Type::Optional(_), Type::Null) => b,
            (Type::Null, b) | (b, Type::Null) if !matches!(b, Type::Null) => Type::Optional(Box::new(b)),
            (Type::Optional(a), Type::Optional(b)) => Type::Optional(Box::new(join(*a, *b))),
            (Type::Optional(a), b) | (b, Type::Optional(a)) => Type::Optional(Box::new(join(*a, b))),
            (Type::Number, Type::Number | Type::Real(..) | Type::Integer(..))
            | (Type::Real(..) | Type::Integer(..), Type::Number) => Type::Number,
            (a @ (Type::Real(..) | Type::Integer(..)), b @ Type::Real(..)) | (a @ Type::Real(..), b @ Type::Integer(..)) => {
                let ((a, b), (c, d)) = (span(&a).unwrap(), span(&b).unwrap());
                Type::Real(a.min(c), b.max(d))
            }
            (Type::Bool, Type::Bool) => Type::Bool,
            (Type::String, Type::String) => Type::String,
            (Type::Null, Type::Null) => Type::Null,
            (Type::Integer(a, b), Type::Integer(c, d)) => Type::Integer(a.min(c), b.max(d)),
            (Type::Object(a), Type::Object(b)) => Type::Object(
                a.into_iter()
                    .filter_map(|(k, v)| b.get(&k).map(|w| (k, join(v, w.clone()))))
                    .collect(),
            ),
            // lists written alike are alike item by item, and otherwise a list of what either holds
            (Type::Array(a), Type::Array(b))
                if a.len() == b.len() && !a.iter().chain(&b).any(|item| matches!(item, Type::Rest(_))) =>
            {
                Type::Array(a.into_iter().zip(b).map(|(a, b)| join(a, b)).collect())
            }
            (a @ (Type::Array(_) | Type::List(_)), b @ (Type::Array(_) | Type::List(_)))
                if materialized(&a) && materialized(&b) =>
            {
                let item = |list: Type| match list {
                    Type::Array(items) => items.into_iter().map(one).reduce(join),
                    Type::List(item) => Some(*item),
                    _ => None,
                };
                match (item(a), item(b)) {
                    (Some(a), Some(b)) => Type::List(Box::new(join(a, b))),
                    (Some(item), None) | (None, Some(item)) => Type::List(Box::new(item)),
                    (None, None) => Type::Array(vec![]),
                }
            }
            (a, b) if materialized(&a) && materialized(&b) => Type::Value,
            _ => Type::Unknown,
        }
    }
}

pub(crate) mod scoring {
    use crate::mocking::{ScorerArg, ScorerLang, ScorerStep};
    use bts_lang::{ArrayElem, BinOp, Func, Number, Part, Range, UnaryOp, Value};
    use std::fmt;

    use super::code::{Expr, Statement, Variable};
    use std::collections::BTreeSet;
    pub(in crate::mocking::code) fn function(
        item: &Item<'_>,
        body: Vec<Statement>,
        fallback: Expr,
        metadata: Expr,
        lang: ScorerLang,
    ) -> super::code::Function {
        use super::code::{Function, Parameter};
        let parameters = if lang == ScorerLang::Python {
            vec![
                Parameter::new("output"),
                Parameter::new("input").with_default(Expr::Null),
                Parameter::new("expected").with_default(Expr::Null),
                Parameter::new("metadata").with_default(Expr::Null),
            ]
        } else {
            vec![
                Parameter::object(&["input", "output", "expected", "metadata"])
                    .typed("{ input?: any; output: any; expected?: any; metadata?: any }"),
            ]
        };
        let mut function = Function::new(fn_name(item.slug), parameters);
        if lang == ScorerLang::Typescript {
            function.returns = Some("{ name: string; score: number; metadata: Record<string, unknown> }".into());
        }
        function.body = body;
        function.body.push(Statement::Return(result(item.name, fallback, metadata)));
        function
    }
    fn result(name: &str, score: Expr, metadata: Expr) -> Expr {
        Expr::Object(vec![
            ("name".into(), Expr::string(name)),
            ("score".into(), score),
            ("metadata".into(), metadata),
        ])
    }
    pub(in crate::mocking::code) struct Compiler<'m> {
        pub lang: ScorerLang,
        pub imports: BTreeSet<&'static str>,
        pub helpers: BTreeSet<Helper>,
        pub next_loop: usize,
        pub metadata: Expr,
        // calls to provider functions, none of which scorer code can run
        pub unsupported: bts_lang::Diags,
        loops: Vec<(String, String)>,
        // the model the scorer being compiled was written in, where its reads of its own fields lead
        graph: Option<&'m bts_lang::Model>,
        // what runs each function the model calls
        functions: &'m [crate::mocking::Function],
        // the fields being read, outermost first
        reading: Vec<bts_lang::BindingId>,
    }
    impl<'m> Compiler<'m> {
        pub fn new(lang: ScorerLang) -> Self {
            Self {
                lang,
                imports: BTreeSet::new(),
                helpers: BTreeSet::new(),
                next_loop: 0,
                metadata: Expr::Object(vec![]),
                unsupported: vec![],
                loops: vec![],
                graph: None,
                functions: &[],
                reading: vec![],
            }
        }
        // starts on one scorer, whose expressions are read where it was written
        pub fn scorer(&mut self, item: &Item<'m>) -> Result<(), Error> {
            self.next_loop = 0;
            self.graph = Some(item.graph);
            self.functions = item.functions;
            let mut fields = Vec::new();
            for id in item.vertex.into_iter().flat_map(|id| &item.graph.vertices[id.0].fields) {
                let binding = &item.graph.bindings[id.0];
                if let [key] = binding.path.as_slice()
                    && matches!(key.as_str(), "reason" | "evidence")
                {
                    fields.push((key.clone(), self.lower(&binding.value)?));
                }
            }
            self.metadata = Expr::Object(fields);
            Ok(())
        }
        fn need(&mut self, helper: Helper) {
            match helper {
                Helper::Lognormal | Helper::Gamma => self.need(Helper::Normal),
                Helper::Beta => self.need(Helper::Gamma),
                _ => {}
            }
            self.helpers.insert(helper);
        }
        pub fn steps(&mut self, steps: &[ScorerStep], name: &str) -> Result<Vec<Statement>, Error> {
            let mut body = Vec::new();
            for step in steps {
                match step {
                    ScorerStep::Guarded(guarded) => {
                        let condition = self.lower(&guarded.cond)?;
                        let mut then_body = self.steps(&guarded.steps, name)?;
                        if let Some(score) = &guarded.score {
                            then_body.push(Statement::Return(result(name, self.lower(score)?, self.metadata.clone())));
                        }
                        body.push(Statement::If {
                            condition,
                            then_body,
                            else_body: vec![],
                        });
                    }
                    ScorerStep::Instances { count, steps } => {
                        let value = self.lower(count)?;
                        let id = self.next_loop;
                        self.next_loop += 1;
                        let python = self.lang == ScorerLang::Python;
                        let suffix = if id == 0 {
                            String::new()
                        } else if python {
                            format!("_{id}")
                        } else {
                            id.to_string()
                        };
                        let count = format!("{}{suffix}", if python { "instance_count" } else { "instanceCount" });
                        let index = format!("{}{suffix}", if python { "instance_index" } else { "instanceIndex" });
                        body.push(Statement::Variable(Variable::constant(&count, value)));
                        let invalid = if python {
                            Expr::call("isinstance", vec![count.clone().into(), "bool".into()]).binary(
                                BinOp::Or,
                                Expr::call("isinstance", vec![count.clone().into(), "int".into()]).not(),
                            )
                        } else {
                            Expr::call(Expr::from("Number").member("isSafeInteger"), vec![count.clone().into()]).not()
                        }
                        .binary(BinOp::Or, Expr::from(count.clone()).binary(BinOp::Lt, Expr::number(0)));
                        body.push(Statement::If {
                            condition: invalid,
                            then_body: vec![Statement::Raise(Expr::New {
                                class: if python { "ValueError" } else { "Error" }.into(),
                                args: vec![Expr::string("instance count must be a non-negative integer")],
                            })],
                            else_body: vec![],
                        });
                        self.loops.push((index.clone(), count.clone()));
                        let nested = self.steps(steps, name)?;
                        self.loops.pop();
                        body.push(Statement::ForRange {
                            index,
                            count: count.into(),
                            body: nested,
                        });
                    }
                }
            }
            Ok(body)
        }
        #[cfg(test)]
        pub fn expr(&mut self, value: &Value, _context: u8) -> Result<String, Error> {
            Ok(crate::mocking::code::languages::rendering::expression(
                &self.lower(value)?,
                self.lang,
            ))
        }
        fn known(&self, value: &Value) -> Known {
            known(self.graph, value, self.hops())
        }
        // no chain of reads is longer than the fields there are
        fn hops(&self) -> usize {
            self.graph.map_or(0, |graph| graph.bindings.len())
        }
        // a read of a field is what the field holds, written where it is read
        fn read(
            &mut self,
            id: bts_lang::BindingId,
            lower: fn(&mut Self, &Value) -> Result<Expr, Error>,
        ) -> Result<Expr, Error> {
            let graph = self.graph.ok_or(Error::Unsupported {
                what: "a read of a field",
            })?;
            if self.reading.contains(&id) {
                return Err(Error::Unsupported {
                    what: "a field that reads itself",
                });
            }
            self.reading.push(id);
            let read = lower(self, &graph.bindings[id.0].value);
            self.reading.pop();
            read
        }
        pub fn lower(&mut self, value: &Value) -> Result<Expr, Error> {
            Ok(match value {
                Value::Str(text) => Expr::string(text),
                Value::Num(number) => Expr::Number(num(number)),
                Value::Bool(value) => Expr::Bool(*value),
                Value::Null => Expr::Null,
                Value::BindingRef(id, _) => self.read(*id, Self::lower)?,
                Value::Context {
                    owner: bts_lang::ElementId::Edge(scope),
                    path,
                } if (path == &["prior_occurrences"] || path == &["current_value"]) => {
                    Expr::Name(format!("{}_{}", path[0], scope.0))
                }
                Value::Context {
                    owner: bts_lang::ElementId::Join(scope),
                    path,
                } if matches!(path.first().map(String::as_str), Some("accumulator" | "arrival")) => path
                    .iter()
                    .skip(if path[0] == "arrival" { 2 } else { 1 })
                    .fold(Expr::Name(format!("fold_{}_{}", scope.0, path[0])), |v, k| {
                        v.index(Expr::string(k))
                    }),
                Value::Context {
                    owner: bts_lang::ElementId::Split(scope),
                    path,
                } if matches!(path.first().map(String::as_str), Some("item" | "index" | "count")) => path
                    .iter()
                    .skip(1)
                    .fold(Expr::Name(format!("each_{}_{}", scope.0, path[0])), |value, key| {
                        value.index(Expr::string(key))
                    }),
                Value::Context { path, .. } => {
                    let Some(first) = path.first() else {
                        return Err(Error::Unsupported {
                            what: "a context read with no key",
                        });
                    };
                    if let Some(key) = loop_key(&path[..1]) {
                        let pair = self.loops.last().ok_or(Error::Unsupported {
                            what: "instance context outside an instance group",
                        })?;
                        return Ok(Expr::from(if key == 0 { pair.0.clone() } else { pair.1.clone() }));
                    }
                    if first == "trace_index" {
                        return Err(Error::Unsupported { what: "trace.index" });
                    }
                    // the caller's arguments, and further keys read inside one
                    let argument = argument(first).ok_or(Error::Unsupported {
                        what: "a context key a scorer is not given",
                    })?;
                    (path.iter().skip(1)).fold(Expr::from(arg_name(argument)), |value, key| value.index(Expr::string(key)))
                }
                Value::Template(template) => Expr::Template(
                    template
                        .parts
                        .iter()
                        .map(|part| match part {
                            Part::Lit(text) => Ok(Expr::string(text)),
                            Part::Dynamic(value) => self.lower(value),
                            Part::BindingRef(id) => self.read(*id, Self::lower),
                        })
                        .collect::<Result<_, _>>()?,
                ),
                Value::Array(array) => Expr::Array(
                    array
                        .elem
                        .iter()
                        .map(|item| match item {
                            ArrayElem::Item(value) => self.lower(value),
                            ArrayElem::Spread(value) => self.lower(value).map(|v| Expr::Spread(Box::new(v))),
                        })
                        .collect::<Result<_, _>>()?,
                ),
                Value::Object(object) => Expr::Object(
                    object
                        .elem
                        .iter()
                        .map(|field| Ok((field.key.clone(), self.lower(&field.value)?)))
                        .collect::<Result<_, Error>>()?,
                ),
                Value::Func {
                    func: Func::Call { function, args, .. },
                    range,
                } => {
                    let found = (self.functions.iter())
                        .find(|known| known.name == function)
                        .ok_or(Error::Unsupported {
                            what: "a function with no implementation",
                        })?;
                    if found.runs(crate::mocking::Consumer::Scorer) {
                        self.call(found, args)?
                    } else {
                        // the call is reported with its location and the rest of the scorer is still checked
                        let diag = super::unsupported_call(found, crate::mocking::Consumer::Scorer, *range);
                        self.unsupported.push(diag);
                        Expr::Null
                    }
                }
                Value::Func { func, .. } => self.func(func)?,
                Value::Unary { op, operand, .. } => Expr::Unary {
                    op: *op,
                    value: Box::new(self.lower(operand)?),
                },
                // whether something written out is null is plain before anything runs
                Value::Binary { .. } if matches!(self.known(value), Known::Bool(_)) => {
                    Expr::Bool(self.known(value) == Known::Bool(true))
                }
                // two integers divide to an integer, dropping the remainder toward zero
                Value::Binary {
                    op: BinOp::Div,
                    lhs,
                    rhs,
                    ..
                } if self.integer(lhs) && self.integer(rhs) => {
                    let quotient = self.lower(lhs)?.binary(BinOp::Div, self.lower(rhs)?);
                    if self.lang == ScorerLang::Python {
                        Expr::call("int", vec![quotient])
                    } else {
                        Expr::call(Expr::from("Math").member("trunc"), vec![quotient])
                    }
                }
                // a remainder takes the sign of what is divided, which python gives only when neither side is negative
                Value::Binary {
                    op: BinOp::Rem,
                    lhs,
                    rhs,
                    ..
                } if self.lang == ScorerLang::Python
                    && self.integer(lhs)
                    && self.integer(rhs)
                    && !(self.non_negative(lhs) && self.non_negative(rhs)) =>
                {
                    self.imports.insert("math");
                    let remainder = Expr::call(Expr::from("math").member("fmod"), vec![self.lower(lhs)?, self.lower(rhs)?]);
                    Expr::call("int", vec![remainder])
                }
                Value::Binary { op, lhs, rhs, .. } => self.lower(lhs)?.binary(*op, self.lower(rhs)?),
                // a condition that is already decided leaves only the branch it takes
                Value::Cond { cond, then, otherwise } => match self.known(cond) {
                    Known::Bool(true) => self.lower(then)?,
                    Known::Bool(false) => self.lower(otherwise)?,
                    _ => Expr::Conditional {
                        condition: Box::new(self.lower(cond)?),
                        yes: Box::new(self.lower(then)?),
                        no: Box::new(self.lower(otherwise)?),
                    },
                },
                Value::Index { target, index, .. } => self.lower(target)?.index(self.lower(index)?),
                Value::Slice { target, start, end, .. } => Expr::Slice {
                    value: Box::new(self.lower(target)?),
                    start: start.as_deref().map(|v| self.lower(v).map(Box::new)).transpose()?,
                    end: end.as_deref().map(|v| self.lower(v).map(Box::new)).transpose()?,
                },
                Value::Input { .. } => {
                    return Err(Error::Unsupported {
                        what: "a value fed along an edge",
                    });
                }
                Value::DefinitionRef { .. } | Value::GraphRef { .. } | Value::FieldRef(_) => {
                    return Err(Error::Unsupported {
                        what: "a reference to a graph element",
                    });
                }
            })
        }
        fn integer(&self, value: &Value) -> bool {
            integer(self.graph, value, self.hops())
        }
        fn non_negative(&self, value: &Value) -> bool {
            non_negative(self.graph, value, self.hops())
        }
        // keep authored numeric types until render or sample has checked them
        fn language_value(&mut self, value: &Value) -> Result<Expr, Error> {
            self.helpers.insert(Helper::Language);
            Ok(match value {
                Value::Num(Number::Float(value)) => Expr::call("_language_float", vec![Expr::Number(format!("{value:?}"))]),
                Value::Object(object) => Expr::Object(
                    object
                        .elem
                        .iter()
                        .map(|field| Ok((field.key.clone(), self.language_value(&field.value)?)))
                        .collect::<Result<_, Error>>()?,
                ),
                Value::Array(array) => Expr::Array(
                    array
                        .elem
                        .iter()
                        .map(|item| match item {
                            ArrayElem::Item(value) => self.language_value(value),
                            ArrayElem::Spread(value) => self.language_value(value).map(|value| Expr::Spread(Box::new(value))),
                        })
                        .collect::<Result<_, _>>()?,
                ),
                Value::BindingRef(id, _) => self.read(*id, Self::language_value)?,
                Value::Cond { cond, then, otherwise } => match self.known(cond) {
                    Known::Bool(true) => self.language_value(then)?,
                    Known::Bool(false) => self.language_value(otherwise)?,
                    _ => Expr::Conditional {
                        condition: Box::new(self.lower(cond)?),
                        yes: Box::new(self.language_value(then)?),
                        no: Box::new(self.language_value(otherwise)?),
                    },
                },
                Value::Index { target, index, .. } => self.language_value(target)?.index(self.lower(index)?),
                Value::Slice { target, start, end, .. } => Expr::Slice {
                    value: Box::new(self.language_value(target)?),
                    start: start.as_deref().map(|value| self.lower(value).map(Box::new)).transpose()?,
                    end: end.as_deref().map(|value| self.lower(value).map(Box::new)).transpose()?,
                },
                Value::Unary {
                    op: UnaryOp::Neg,
                    operand,
                    ..
                } => Expr::call(
                    "_language_math",
                    vec![Expr::string("neg"), Expr::Array(vec![self.language_value(operand)?])],
                ),
                Value::Binary { op, lhs, rhs, .. }
                    if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem) =>
                {
                    let op = match op {
                        BinOp::Add => "+",
                        BinOp::Sub => "-",
                        BinOp::Mul => "*",
                        BinOp::Div => "/",
                        _ => "%",
                    };
                    Expr::call(
                        "_language_math",
                        vec![
                            Expr::string(op),
                            Expr::Array(vec![self.language_value(lhs)?, self.language_value(rhs)?]),
                        ],
                    )
                }
                Value::Func {
                    func: Func::Choice(options),
                    ..
                } => {
                    let values = Expr::Array(
                        options
                            .iter()
                            .map(|value| self.language_value(value))
                            .collect::<Result<_, _>>()?,
                    );
                    if self.lang == ScorerLang::Python {
                        self.imports.insert("random");
                        Expr::call(Expr::from("random").member("choice"), vec![values])
                    } else {
                        self.need(Helper::Choice);
                        Expr::call("choice", vec![values])
                    }
                }
                Value::Func {
                    func: Func::Weighted(options),
                    ..
                } => {
                    if self.lang == ScorerLang::Python {
                        self.imports.insert("random");
                        Expr::Call {
                            function: Box::new(Expr::from("random").member("choices")),
                            args: vec![Expr::Array(
                                options
                                    .iter()
                                    .map(|option| self.language_value(&option.value))
                                    .collect::<Result<_, _>>()?,
                            )],
                            keywords: vec![(
                                "weights".into(),
                                Expr::Array(
                                    options
                                        .iter()
                                        .map(|option| Expr::Number(format!("{:?}", option.weight)))
                                        .collect(),
                                ),
                            )],
                        }
                        .index(Expr::number(0))
                    } else {
                        self.need(Helper::Weighted);
                        Expr::call(
                            "weighted",
                            vec![Expr::Array(
                                options
                                    .iter()
                                    .map(|option| {
                                        Ok(Expr::Array(vec![
                                            self.language_value(&option.value)?,
                                            Expr::Number(format!("{:?}", option.weight)),
                                        ]))
                                    })
                                    .collect::<Result<_, Error>>()?,
                            )],
                        )
                    }
                }
                Value::Func {
                    func: Func::Abs { value },
                    ..
                } => Expr::call(
                    "_language_math",
                    vec![Expr::string("abs"), Expr::Array(vec![self.language_value(value)?])],
                ),
                Value::Func {
                    func: Func::Min(values) | Func::Max(values),
                    ..
                } => {
                    let op = if matches!(value, Value::Func { func: Func::Min(_), .. }) {
                        "min"
                    } else {
                        "max"
                    };
                    Expr::call(
                        "_language_math",
                        vec![
                            Expr::string(op),
                            Expr::Array(
                                values
                                    .iter()
                                    .map(|value| self.language_value(value))
                                    .collect::<Result<_, _>>()?,
                            ),
                        ],
                    )
                }
                Value::Func {
                    func: Func::Clamp { value, min, max },
                    ..
                } => Expr::call(
                    "_language_math",
                    vec![
                        Expr::string("clamp"),
                        Expr::Array(vec![
                            self.language_value(value)?,
                            self.language_value(min)?,
                            self.language_value(max)?,
                        ]),
                    ],
                ),
                Value::Func {
                    func:
                        Func::Range(Range::Float { .. })
                        | Func::Normal { .. }
                        | Func::Lognormal { .. }
                        | Func::Exponential { .. }
                        | Func::Pareto { .. }
                        | Func::Beta { .. },
                    ..
                } => Expr::call("_language_float", vec![self.lower(value)?]),
                Value::Func {
                    func: Func::Sample { array, count },
                    ..
                } => {
                    let random = if self.lang == ScorerLang::Python {
                        self.imports.insert("random");
                        Expr::from("random").member("random")
                    } else {
                        Expr::from("Math").member("random")
                    };
                    Expr::call(
                        "_language_sample",
                        vec![self.language_value(array)?, self.language_value(count)?, random],
                    )
                }
                _ => self.lower(value)?,
            })
        }
        fn func(&mut self, func: &Func) -> Result<Expr, Error> {
            let python = self.lang == ScorerLang::Python;
            let number = |v: f64| Expr::Number(format!("{v:?}"));
            let method = |value: Expr, name: &str, args: Vec<Expr>| Expr::call(value.member(name), args);
            let native = |py: &str, ts: &str| {
                if python {
                    Expr::from(py)
                } else {
                    Expr::from("Math").member(ts)
                }
            };
            Ok(match func {
                // the caller looks the function up and goes through `call`
                Func::Call { .. } => {
                    return Err(Error::Unsupported {
                        what: "a provider function",
                    });
                }
                Func::Choice(options) => {
                    let args = vec![Expr::Array(options.iter().map(|v| self.lower(v)).collect::<Result<_, _>>()?)];
                    if python {
                        self.imports.insert("random");
                        Expr::call(Expr::from("random").member("choice"), args)
                    } else {
                        self.need(Helper::Choice);
                        Expr::call("choice", args)
                    }
                }
                Func::Range(Range::Int { min, max }) => {
                    let target = if python {
                        self.imports.insert("random");
                        Expr::from("random").member("randint")
                    } else {
                        self.need(Helper::RandInt);
                        "randomInt".into()
                    };
                    Expr::call(target, vec![Expr::number(min), Expr::number(max)])
                }
                Func::Range(Range::Float { min, max }) => {
                    if python {
                        self.imports.insert("random");
                        Expr::call(Expr::from("random").member("uniform"), vec![number(*min), number(*max)])
                    } else {
                        number(*min).binary(
                            BinOp::Add,
                            Expr::call(Expr::from("Math").member("random"), vec![])
                                .binary(BinOp::Mul, number(*max).binary(BinOp::Sub, number(*min))),
                        )
                    }
                }
                Func::Weighted(options) => {
                    if python {
                        self.imports.insert("random");
                        Expr::Call {
                            function: Box::new(Expr::from("random").member("choices")),
                            args: vec![Expr::Array(
                                options.iter().map(|v| self.lower(&v.value)).collect::<Result<_, _>>()?,
                            )],
                            keywords: vec![(
                                "weights".into(),
                                Expr::Array(options.iter().map(|v| number(v.weight)).collect()),
                            )],
                        }
                        .index(Expr::number(0))
                    } else {
                        self.need(Helper::Weighted);
                        Expr::call(
                            "weighted",
                            vec![Expr::Array(
                                options
                                    .iter()
                                    .map(|v| Ok(Expr::Array(vec![self.lower(&v.value)?, number(v.weight)])))
                                    .collect::<Result<_, Error>>()?,
                            )],
                        )
                    }
                }
                Func::Normal { mean, stddev }
                | Func::Lognormal {
                    median: mean,
                    sigma: stddev,
                }
                | Func::Beta {
                    alpha: mean,
                    beta: stddev,
                }
                | Func::Pareto {
                    min: mean,
                    shape: stddev,
                } => {
                    let (py, ts, helper) = match func {
                        Func::Normal { .. } => ("gauss", "normal", Helper::Normal),
                        Func::Lognormal { .. } => ("lognormvariate", "lognormal", Helper::Lognormal),
                        Func::Beta { .. } => ("betavariate", "beta", Helper::Beta),
                        _ => ("paretovariate", "pareto", Helper::Pareto),
                    };
                    if python {
                        self.imports.insert("random");
                        if matches!(func, Func::Pareto { .. }) {
                            number(*mean).binary(BinOp::Mul, Expr::call(Expr::from("random").member(py), vec![number(*stddev)]))
                        } else {
                            let first = if matches!(func, Func::Lognormal { .. }) {
                                self.imports.insert("math");
                                Expr::call(Expr::from("math").member("log"), vec![number(*mean)])
                            } else {
                                number(*mean)
                            };
                            Expr::call(Expr::from("random").member(py), vec![first, number(*stddev)])
                        }
                    } else {
                        self.need(helper);
                        Expr::call(ts, vec![number(*mean), number(*stddev)])
                    }
                }
                Func::Exponential { mean } => {
                    if python {
                        self.imports.insert("random");
                        Expr::call(
                            Expr::from("random").member("expovariate"),
                            vec![Expr::number(1).binary(BinOp::Div, number(*mean))],
                        )
                    } else {
                        self.need(Helper::Exponential);
                        Expr::call("exponential", vec![number(*mean)])
                    }
                }
                Func::Poisson { mean } => {
                    if python {
                        self.imports.insert("math");
                        self.imports.insert("random");
                    }
                    self.need(Helper::Poisson);
                    Expr::call("poisson", vec![number(*mean)])
                }
                Func::Chance { probability } => {
                    let target = if python {
                        self.imports.insert("random");
                        Expr::from("random").member("random")
                    } else {
                        Expr::from("Math").member("random")
                    };
                    Expr::call(target, vec![]).binary(BinOp::Lt, number(*probability))
                }
                Func::Upper { text } | Func::Lower { text } | Func::Trim { text } => {
                    let name = match (func, python) {
                        (Func::Upper { .. }, true) => "upper",
                        (Func::Upper { .. }, false) => "toUpperCase",
                        (Func::Lower { .. }, true) => "lower",
                        (Func::Lower { .. }, false) => "toLowerCase",
                        (_, true) => "strip",
                        _ => "trim",
                    };
                    method(self.lower(text)?, name, vec![])
                }
                Func::Replace { text, from, to } => method(
                    self.lower(text)?,
                    if python { "replace" } else { "replaceAll" },
                    vec![self.lower(from)?, self.lower(to)?],
                ),
                Func::Split { text, separator } => method(self.lower(text)?, "split", vec![self.lower(separator)?]),
                Func::Join { array, separator } => {
                    if python {
                        method(self.lower(separator)?, "join", vec![self.lower(array)?])
                    } else {
                        method(self.lower(array)?, "join", vec![self.lower(separator)?])
                    }
                }
                Func::Render { template, values } => {
                    self.helpers.insert(Helper::Language);
                    Expr::call("_language_render", vec![self.lower(template)?, self.language_value(values)?])
                }
                Func::Compose { array, separator } => {
                    self.helpers.insert(Helper::Language);
                    Expr::call("_language_compose", vec![self.lower(array)?, self.lower(separator)?])
                }
                Func::Sample { array, count } => {
                    self.helpers.insert(Helper::Language);
                    let random = if python {
                        self.imports.insert("random");
                        Expr::from("random").member("random")
                    } else {
                        Expr::from("Math").member("random")
                    };
                    Expr::call(
                        "_language_sample",
                        vec![self.lower(array)?, self.language_value(count)?, random],
                    )
                }
                Func::Repeat {
                    scope,
                    body,
                    guard,
                    limit,
                } => {
                    self.need(Helper::Language);
                    let callback = |expr| Expr::Lambda {
                        parameters: ["prior_occurrences", "current_value"]
                            .iter()
                            .map(|key| super::code::Parameter::new(format!("{key}_{}", scope.0)))
                            .collect(),
                        value: Box::new(expr),
                    };
                    Expr::call(
                        "_language_repeat",
                        vec![self.lower(limit)?, callback(self.lower(body)?), callback(self.lower(guard)?)],
                    )
                }
                Func::Fold {
                    scope,
                    items,
                    initial,
                    combine,
                } => {
                    self.need(Helper::Language);
                    Expr::call(
                        "_language_fold",
                        vec![
                            self.lower(items)?,
                            self.lower(initial)?,
                            Expr::Lambda {
                                parameters: ["accumulator", "arrival"]
                                    .iter()
                                    .map(|key| super::code::Parameter::new(format!("fold_{}_{key}", scope.0)))
                                    .collect(),
                                value: Box::new(self.lower(combine)?),
                            },
                        ],
                    )
                }
                Func::Collect {
                    scope,
                    items,
                    body,
                    violation,
                } => {
                    self.need(Helper::Language);
                    let parameters = ["item", "index", "count"]
                        .iter()
                        .map(|key| super::code::Parameter::new(format!("each_{}_{key}", scope.0)))
                        .collect();
                    Expr::call(
                        "_language_collect",
                        vec![
                            self.lower(items)?,
                            Expr::Lambda {
                                parameters,
                                value: Box::new(self.lower(body)?),
                            },
                            Expr::string(violation.as_deref().unwrap_or("")),
                        ],
                    )
                }
                Func::Sequence { start, end } => {
                    self.need(Helper::Language);
                    Expr::call(
                        "_language_sequence",
                        vec![self.language_value(start)?, self.language_value(end)?],
                    )
                }
                Func::Contains { target, needle } if !python => {
                    self.need(Helper::Contains);
                    Expr::call("_contains", vec![self.lower(target)?, self.lower(needle)?])
                }
                Func::Contains { target, needle } => {
                    Expr::Contains(Box::new(self.lower(needle)?), Box::new(self.lower(target)?))
                }
                Func::StartsWith { text, prefix } => method(
                    self.lower(text)?,
                    if python { "startswith" } else { "startsWith" },
                    vec![self.lower(prefix)?],
                ),
                Func::EndsWith { text, suffix } => method(
                    self.lower(text)?,
                    if python { "endswith" } else { "endsWith" },
                    vec![self.lower(suffix)?],
                ),
                Func::Len { target } => {
                    let value = self.lower(target)?;
                    if python {
                        Expr::call("len", vec![value])
                    } else {
                        value.member("length")
                    }
                }
                Func::Format { pieces, args } => {
                    let mut parts = vec![];
                    for (i, piece) in pieces.iter().enumerate() {
                        if !piece.is_empty() {
                            parts.push(Expr::string(piece));
                        }
                        if let Some(arg) = args.get(i) {
                            parts.push(self.lower(arg)?);
                        }
                    }
                    Expr::Template(parts)
                }
                Func::Clamp { value, min, max } => Expr::call(
                    native("max", "max"),
                    vec![
                        self.lower(min)?,
                        Expr::call(native("min", "min"), vec![self.lower(max)?, self.lower(value)?]),
                    ],
                ),
                Func::Round { value } => {
                    if python {
                        self.imports.insert("math");
                    }
                    self.need(Helper::Round);
                    Expr::call(
                        if python { "round_away_from_zero" } else { "roundAwayFromZero" },
                        vec![self.lower(value)?],
                    )
                }
                Func::Floor { value } | Func::Ceil { value } | Func::Abs { value } => {
                    let name = match func {
                        Func::Floor { .. } => "floor",
                        Func::Ceil { .. } => "ceil",
                        _ => "abs",
                    };
                    let target = if python && name == "abs" {
                        Expr::from("abs")
                    } else if python {
                        self.imports.insert("math");
                        Expr::from("math").member(name)
                    } else {
                        Expr::from("Math").member(name)
                    };
                    Expr::call(target, vec![self.lower(value)?])
                }
                Func::Min(values) | Func::Max(values) => {
                    let name = if matches!(func, Func::Min(_)) { "min" } else { "max" };
                    Expr::call(
                        native(name, name),
                        values.iter().map(|v| self.lower(v)).collect::<Result<_, _>>()?,
                    )
                }
                Func::Uuid => {
                    if python {
                        self.imports.insert("uuid");
                        Expr::call("str", vec![Expr::call(Expr::from("uuid").member("uuid4"), vec![])])
                    } else {
                        Expr::call(Expr::from("crypto").member("randomUUID"), vec![])
                    }
                }
                Func::Hex { length } | Func::Alphanum { length } => {
                    let hex = matches!(func, Func::Hex { .. });
                    if python {
                        self.imports.insert("random");
                        let pool = if hex {
                            Expr::string("0123456789abcdef")
                        } else {
                            self.imports.insert("string");
                            Expr::from("string")
                                .member("ascii_letters")
                                .binary(BinOp::Add, Expr::from("string").member("digits"))
                        };
                        method(
                            Expr::string(""),
                            "join",
                            vec![Expr::Call {
                                function: Box::new(Expr::from("random").member("choices")),
                                args: vec![pool],
                                keywords: vec![("k".into(), Expr::number(length))],
                            }],
                        )
                    } else {
                        self.need(if hex { Helper::Hex } else { Helper::Alphanum });
                        Expr::call(if hex { "randomHex" } else { "randomAlphanum" }, vec![Expr::number(length)])
                    }
                }
            })
        }
        // a call to a function a provider supplies, by the name scorer code calls it
        fn call(&mut self, function: &crate::mocking::Function, args: &[Value]) -> Result<Expr, Error> {
            let python = self.lang == ScorerLang::Python;
            // the capability check reports a call a scorer cannot make first, with its location
            let (Some(helper), Some(name)) = (function.helper(self.lang), function.scorer(self.lang)) else {
                return Err(Error::Unsupported {
                    what: "a provider function",
                });
            };
            // a scorer file has no runtime module, so the text that defines the call comes along
            if let Some(runtime) = helper.runtime {
                self.helpers.insert(Helper::Runtime(runtime));
            }
            let mut args = args.iter().map(|arg| self.lower(arg)).collect::<Result<Vec<_>, _>>()?;
            if let Some(operation) = helper.operation {
                args = vec![Expr::string(operation), Expr::Array(args)];
            }
            if helper.random {
                args.push(if python {
                    self.imports.insert("random");
                    Expr::from("random").member("random")
                } else {
                    Expr::from("Math").member("random")
                });
            }
            Ok(Expr::call(name, args))
        }
    }

    // language-neutral runtime helpers a generated scorer may need; collected
    // during emission so only used snippets appear, in declaration order (normal
    // first, its dependents after)
    #[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
    pub(in crate::mocking::code) enum Helper {
        Language,
        Contains,
        // the text a provider's functions are defined in
        Runtime(crate::mocking::Runtime),
        Normal,
        Gamma,
        Lognormal,
        Exponential,
        Pareto,
        Beta,
        Poisson,
        Choice,
        Weighted,
        RandInt,
        Hex,
        Alphanum,
        Round,
    }

    pub(crate) use crate::mocking::code::contracts::Item;

    // Every provider function call the scorer would emit, which scorer code cannot run.
    pub(crate) fn unsupported(item: &Item<'_>) -> bts_lang::Diags {
        let mut compiler = Compiler::new(ScorerLang::Python);
        let _ = compiler.scorer(item);
        // a failure for another reason is reported when the module is emitted
        let _ = compiler.steps(item.steps, item.name);
        let _ = compiler.lower(item.score);
        compiler.unsupported
    }

    // Render named scorer functions with their shared imports and helpers.
    pub(crate) fn module(lang: ScorerLang, items: &[Item]) -> Result<String, Error> {
        match lang {
            ScorerLang::Python => crate::mocking::code::languages::python::source(items),
            ScorerLang::Typescript => crate::mocking::code::languages::typescript::source(items),
        }
    }

    // json-style escaping; both languages read the result inside double quotes
    pub(in crate::mocking::code) fn escape(text: &str) -> String {
        let mut escaped = String::with_capacity(text.len());
        for part in text.chars() {
            match part {
                '\\' => escaped.push_str("\\\\"),
                '"' => escaped.push_str("\\\""),
                '\n' => escaped.push_str("\\n"),
                '\r' => escaped.push_str("\\r"),
                '\t' => escaped.push_str("\\t"),
                part => escaped.push(part),
            }
        }
        escaped
    }

    // what a comparison with null comes to before anything runs
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Known {
        Null,
        Bool(bool),
        // something written out that is not null
        Written,
        Unknown,
    }

    // A read of a field is followed, and a condition that is already decided leaves the branch it takes.
    // The hops bound how many reads are followed, so fields that read each other come to an end.
    fn known(graph: Option<&bts_lang::Model>, value: &Value, hops: usize) -> Known {
        match value {
            Value::Null => Known::Null,
            Value::Bool(value) => Known::Bool(*value),
            Value::Str(_) | Value::Num(_) | Value::Array(_) | Value::Object(_) => Known::Written,
            Value::BindingRef(id, _) => match (graph, hops.checked_sub(1)) {
                (Some(graph), Some(hops)) => known(Some(graph), &graph.bindings[id.0].value, hops),
                _ => Known::Unknown,
            },
            Value::Cond { cond, then, otherwise } => match known(graph, cond, hops) {
                Known::Bool(true) => known(graph, then, hops),
                Known::Bool(false) => known(graph, otherwise, hops),
                _ => Known::Unknown,
            },
            Value::Binary {
                op: op @ (BinOp::Eq | BinOp::Ne),
                lhs,
                rhs,
                ..
            } => {
                let (left, right) = (known(graph, lhs, hops), known(graph, rhs, hops));
                if left == Known::Unknown || right == Known::Unknown || (left != Known::Null && right != Known::Null) {
                    return Known::Unknown;
                }
                Known::Bool((left == right) == (*op == BinOp::Eq))
            }
            _ => Known::Unknown,
        }
    }

    // What a condition comes to before anything runs, when that is already plain.
    pub(crate) fn decided(graph: &bts_lang::Model, condition: &Value) -> Option<bool> {
        match known(Some(graph), condition, graph.bindings.len()) {
            Known::Bool(decided) => Some(decided),
            _ => None,
        }
    }

    // the loop value a context key of a scorer names: 0 for the index, 1 for the count
    fn loop_key(path: &[String]) -> Option<usize> {
        match path {
            [key] if key == "index" => Some(0),
            [key] if key == "count" || key == "item" => Some(1),
            _ => None,
        }
    }

    // whether a value is an integer wherever it is computed, as far as the shape alone says
    fn integer(graph: Option<&bts_lang::Model>, value: &Value, hops: usize) -> bool {
        let whole = |value: &Value| integer(graph, value, hops);
        match value {
            Value::Num(Number::Int(_)) => true,
            Value::Context { path, .. } => loop_key(path).is_some(),
            Value::BindingRef(id, _) => match (graph, hops.checked_sub(1)) {
                (Some(graph), Some(hops)) => integer(Some(graph), &graph.bindings[id.0].value, hops),
                _ => false,
            },
            Value::Unary {
                op: UnaryOp::Neg,
                operand,
                ..
            } => whole(operand),
            Value::Binary { op, lhs, rhs, .. } => {
                matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem) && whole(lhs) && whole(rhs)
            }
            Value::Cond { cond, then, otherwise } => match known(graph, cond, hops) {
                Known::Bool(true) => whole(then),
                Known::Bool(false) => whole(otherwise),
                _ => whole(then) && whole(otherwise),
            },
            Value::Func { func, .. } => match func {
                Func::Len { .. }
                | Func::Poisson { .. }
                | Func::Round { .. }
                | Func::Floor { .. }
                | Func::Ceil { .. }
                | Func::Range(Range::Int { .. }) => true,
                Func::Abs { value } => whole(value),
                Func::Clamp { value, min, max } => whole(value) && whole(min) && whole(max),
                Func::Min(values) | Func::Max(values) | Func::Choice(values) => values.iter().all(whole),
                _ => false,
            },
            _ => false,
        }
    }
    // whether an integer is sure not to be negative
    fn non_negative(graph: Option<&bts_lang::Model>, value: &Value, hops: usize) -> bool {
        let positive = |value: &Value| non_negative(graph, value, hops);
        match value {
            Value::Num(Number::Int(value)) => *value >= 0,
            Value::Context { path, .. } => loop_key(path).is_some(),
            Value::BindingRef(id, _) => match (graph, hops.checked_sub(1)) {
                (Some(graph), Some(hops)) => non_negative(Some(graph), &graph.bindings[id.0].value, hops),
                _ => false,
            },
            Value::Binary { op, lhs, rhs, .. } => match op {
                BinOp::Add | BinOp::Mul | BinOp::Div => positive(lhs) && positive(rhs),
                BinOp::Rem => positive(lhs),
                _ => false,
            },
            Value::Cond { cond, then, otherwise } => match known(graph, cond, hops) {
                Known::Bool(true) => positive(then),
                Known::Bool(false) => positive(otherwise),
                _ => positive(then) && positive(otherwise),
            },
            Value::Func { func, .. } => match func {
                Func::Len { .. } | Func::Poisson { .. } | Func::Abs { .. } => true,
                Func::Range(Range::Int { min, .. }) => *min >= 0,
                Func::Clamp { min, .. } => positive(min),
                Func::Min(values) | Func::Choice(values) => values.iter().all(positive),
                Func::Max(values) => values.iter().any(positive),
                _ => false,
            },
            _ => false,
        }
    }

    pub(in crate::mocking::code) fn num(number: &Number) -> String {
        match number {
            Number::Int(value) => value.to_string(),
            Number::Float(value) => format!("{value:?}"),
        }
    }

    // the argument a context key of a scorer names
    pub(crate) fn argument(key: &str) -> Option<ScorerArg> {
        Some(match key {
            "input" => ScorerArg::Input,
            "output" => ScorerArg::Output,
            "expected" => ScorerArg::Expected,
            "metadata" => ScorerArg::Metadata,
            _ => return None,
        })
    }

    pub(in crate::mocking::code) fn arg_name(arg: ScorerArg) -> &'static str {
        match arg {
            ScorerArg::Input => "input",
            ScorerArg::Output => "output",
            ScorerArg::Expected => "expected",
            ScorerArg::Metadata => "metadata",
        }
    }

    // Slugs contain only lowercase ASCII letters, digits, and hyphens. This
    // mapping stays unique while producing an identifier safe in both languages.
    pub(in crate::mocking::code) fn fn_name(slug: &str) -> String {
        format!("scorer_{}", slug.replace('-', "_"))
    }

    #[derive(Debug)]
    pub(crate) enum Error {
        // the modeler rejects everything untranspilable, so this only fires on a
        // contract break between the language model and code generation
        Unsupported { what: &'static str },
    }

    impl fmt::Display for Error {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Unsupported { what } => {
                    write!(
                        formatter,
                        "scorer expression contains {what}, which cannot emit as scorer code"
                    )
                }
            }
        }
    }

    impl std::error::Error for Error {}
}

pub(crate) fn cases(
    model: &Model,
    name: &str,
    cases: &[crate::mocking::Case],
    seed: u64,
    lang: ScorerLang,
) -> Result<Vec<Json>, String> {
    fn safe_numbers(value: &Json) -> bool {
        match value {
            Json::Number(number) => {
                number
                    .as_i64()
                    .is_none_or(|n| (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&n))
                    && number.as_u64().is_none_or(|n| n <= 9_007_199_254_740_991)
            }
            Json::Array(values) => values.iter().all(safe_numbers),
            Json::Object(values) => values.values().all(safe_numbers),
            _ => true,
        }
    }

    let mut rows = Vec::new();
    for case in cases {
        let context = |message: String| format!("generated eval dataset {:?}, case {:?}: {message}", name, case.name);
        let key = json!([name, case.name]).to_string();
        let hash = crate::mocking::data::stable_uuid(&key);
        let case_seed = seed ^ u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
        let row = crate::mocking::data::case_snapshot(model, case, case_seed)
            .map_err(|error| context(error.to_string()))?
            .project(&())
            .map_err(|_| context("local attachments cannot be embedded in generated eval cases".into()))?;
        if row.get("metadata").is_some_and(|metadata| !metadata.is_object()) {
            return Err(context("metadata must evaluate to an object".into()));
        }
        if row
            .get("tags")
            .is_some_and(|tags| !tags.as_array().is_some_and(|tags| tags.iter().all(Json::is_string)))
        {
            return Err(context("tags must evaluate to an array of strings".into()));
        }
        if lang == ScorerLang::Typescript && !safe_numbers(&row) {
            return Err(context("an integer exceeds TypeScript's safe integer range".into()));
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err(format!("generated eval dataset {:?} has no cases", name));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use crate::mocking::ScorerLang;
    use crate::mocking::code::{
        languages::rendering as emission,
        lowering::code::{Expr, Function, Parameter, Statement, Variable},
    };

    #[test]
    fn function_scopes_own_parameters_and_locals_without_leaking_nested_bindings() {
        let mut outer = Function::new("outer", vec![Parameter::object(&["input", "output"])]);
        assert!(outer.declare("input", "0").is_err());
        outer.declare("result", "output").unwrap();
        assert!(outer.declare("result", "1").is_err());
        let mut inner = Function::new("inner", vec![Parameter::new("input")]);
        inner.declare("result", "input").unwrap();
        inner.declare("private_value", "1").unwrap();
        outer.body.push(Statement::Function(inner));
        assert_eq!(outer.local_names(), ["input", "output", "result", "inner"]);
        assert!(outer.declare("inner", "0").is_err());
        outer.declare("private_value", "2").unwrap();
    }

    #[test]
    fn emits_nested_functions_mutable_declarations_and_reassignments() {
        let mut outer = Function::new("outer", vec![Parameter::new("input").with_default(Expr::number(1))]);
        outer.body.push(Statement::Variable(Variable::Declare {
            name: "result".into(),
            value: "input".into(),
            mutable: true,
            annotation: None,
        }));
        let mut inner = Function::new("inner", vec![Parameter::new("value")]);
        inner.body.push(Statement::Return("value".into()));
        outer.body.push(Statement::Function(inner));
        outer.body.push(Statement::Variable(Variable::Assign {
            name: "result".into(),
            value: Expr::call("inner", vec!["result".into()]),
        }));
        outer.body.push(Statement::Return("result".into()));
        assert_eq!(
            emission::function(&outer, ScorerLang::Python, 4),
            "def outer(input=1):\n    result = input\n    def inner(value):\n        return value\n    result = inner(result)\n    return result\n"
        );
        assert_eq!(
            emission::function(&outer, ScorerLang::Typescript, 2),
            "function outer(input = 1) {\n  let result = input;\n  function inner(value) {\n    return value;\n  }\n  result = inner(result);\n  return result;\n}\n"
        );
    }

    #[test]
    fn preserves_signature_features_and_empty_bodies() {
        let mut function = Function::new(
            "task",
            vec![
                Parameter::new("input"),
                Parameter::new("limit").with_default(Expr::number(1)).keyword(),
            ],
        );
        function.asynchronous = true;
        assert_eq!(
            emission::function(&function, ScorerLang::Python, 4),
            "async def task(input, *, limit=1):\n    pass\n"
        );
        function.parameters = vec![Parameter::object(&["input", "output"]).typed("{ input: number; output: number }")];
        function.exported = true;
        function.returns = Some("Promise<void>".into());
        assert_eq!(
            emission::function(&function, ScorerLang::Typescript, 2),
            "export async function task({ input, output }: { input: number; output: number }): Promise<void> {\n}\n"
        );
    }
    #[test]
    fn expression_precedence_preserves_grouping_and_short_circuiting() {
        use crate::mocking::{BinOp, UnaryOp};
        let subtraction = Expr::from("a").binary(BinOp::Sub, Expr::from("b").binary(BinOp::Sub, "c".into()));
        let comparison = Expr::from("a").binary(BinOp::Lt, "b".into()).binary(BinOp::Eq, "c".into());
        let conditional = Expr::Conditional {
            condition: Box::new("enabled".into()),
            yes: Box::new(Expr::call("work", vec![])),
            no: Box::new(Expr::number(0)),
        };
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            assert_eq!(emission::expression(&subtraction, lang), "a - (b - c)");
            assert_eq!(
                emission::expression(
                    &Expr::Unary {
                        op: UnaryOp::Neg,
                        value: Box::new(Expr::number(-1))
                    },
                    lang
                ),
                "-(-1)"
            );
            let grouped = emission::expression(&Expr::number(2).binary(BinOp::Mul, conditional.clone()), lang);
            assert!(grouped.starts_with("2 * ("));
        }
        assert_eq!(emission::expression(&comparison, ScorerLang::Python), "(a < b) == c");
        assert_eq!(emission::expression(&comparison, ScorerLang::Typescript), "(a < b) === c");
        assert_eq!(
            emission::expression(
                &Expr::Bool(false).binary(BinOp::And, Expr::call("fail", vec![])),
                ScorerLang::Python
            ),
            "False and fail()"
        );
        assert_eq!(
            emission::expression(
                &Expr::Bool(false).binary(BinOp::And, Expr::call("fail", vec![])),
                ScorerLang::Typescript
            ),
            "false && fail()"
        );
    }

    #[test]
    fn dependency_reads_ignore_literals_and_respect_closure_scopes() {
        use crate::mocking::code::lowering::code::{Dependency, references};
        use std::collections::HashSet;
        let literal = Expr::string("_read(root, \"output\") captured()");
        assert!(literal.references().is_empty());
        let local_read = Expr::from("local")
            .member("output")
            .read(Dependency::Field("local".into(), "output".into()));
        let expression = Expr::Array(vec![local_read, Expr::from("captured"), literal]).lambda(vec![Parameter::new("local")]);
        assert_eq!(
            expression.references(),
            HashSet::from([Dependency::Variable("captured".into())])
        );
        let mut nested = Function::new("nested", vec![Parameter::new("argument").with_default("default_value")]);
        nested.declare("local", "argument").unwrap();
        nested
            .body
            .push(Statement::Return(Expr::Array(vec!["local".into(), "captured".into()])));
        assert_eq!(
            references(&[Statement::Function(nested)]),
            HashSet::from([
                Dependency::Variable("captured".into()),
                Dependency::Variable("default_value".into())
            ])
        );
    }

    #[test]
    fn dependency_order_uses_semantic_reads_and_rejects_cycles() {
        use crate::mocking::code::{
            lowering::code::Dependency,
            planning::{Operation, order},
        };
        use std::collections::HashSet;
        let input = Dependency::Field("root".into(), "input".into());
        let output = Dependency::Field("root".into(), "output".into());
        let operation = |key, reads, value| Operation {
            key,
            provides: Vec::new(),
            reads,
            code: vec![Statement::Evaluate(Expr::string(value))],
        };
        let body = order(
            vec![
                operation(output.clone(), HashSet::from([input.clone()]), "output"),
                operation(input.clone(), HashSet::new(), "input"),
            ],
            "root",
        )
        .unwrap();
        assert!(matches!(&body[0],Statement::Evaluate(Expr::String(value)) if value=="input"));
        assert!(
            order(
                vec![
                    operation(output.clone(), HashSet::from([input.clone()]), "output"),
                    operation(input, HashSet::from([output]), "input")
                ],
                "root"
            )
            .is_err()
        );
    }
}
