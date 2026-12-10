//! The syntax tree a source parses into.
use crate::diag::SrcRange;
use std::fmt;

/// Candidate graph paths before semantic validation.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphDocument {
    /// Rewrite statements in source order.
    pub rules: Vec<RewriteRule>,
    /// Definition statements in source order.
    pub definitions: Vec<Definition>,
    /// Root paths in source order.
    pub paths: Vec<GraphPath>,
}

/// A structural match and the replacement applied for each match.
#[derive(Debug, Clone, PartialEq)]
pub struct RewriteRule {
    /// The shape matched before applying this rule.
    pub pattern: GraphPattern,
    /// The path added or vertex updated.
    pub action: RuleAction,
    /// The entire statement.
    pub range: SrcRange,
}

/// The right side of a rewrite rule.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleAction {
    /// Remove the captured elements.
    Remove(Removal, String),
    /// Add one path.
    Add(Box<GraphPath>),
    /// Set properties and add fields to a captured vertex.
    Update(String, Vec<Attr>, Vec<Attr>),
}

/// The boundary around a capture in a removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// A vertex in parentheses.
    Vertex,
    /// An edge between pipes.
    Edge,
    /// A named group between slashes.
    Path,
}

/// A `+` statement defining one kind or schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    /// The defined name, its construct, property descriptors and field descriptors.
    pub head: GraphVertexDecl,
    /// Relationship edges, before checking that each one starts at the head.
    pub steps: Vec<GraphStep>,
    /// Complete statement location.
    pub range: SrcRange,
}

/// A path with its structural attachment preserved.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphPath {
    /// The vertex, selector or join introducing this path.
    pub start: GraphOrigin,
    /// Connections in source order.
    pub steps: Vec<GraphStep>,
    /// The path range, including the terminator for a root statement.
    pub range: SrcRange,
}

/// The authoring position at the start of a path.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphOrigin {
    /// A root vertex declaration or an endpoint reference.
    Vertex(GraphVertex),
    /// A reference selecting a target of the enclosing split.
    Selector(Expr),
    /// A join combining explicitly listed incoming edges.
    Join(GraphJoin),
}

/// A connection or split from the current vertex.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphStep {
    /// An control, data or other connection.
    Edge(GraphEdgeStep),
    /// A typed split with structurally attached continuations.
    Split(GraphSplit),
    /// Aligned continuation lines, each a chain starting from the current vertex.
    Arms(Vec<Vec<GraphStep>>),
}

/// A typed split and the paths attached to it by layout.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphSplit {
    /// The authored name, kind and properties.
    pub header: GraphHeader,
    /// Each entry contains exactly one connection step.
    pub entries: Vec<GraphEdgeStep>,
    /// Sibling selectors and joins, never implicit connections to each other.
    pub continuations: Vec<GraphPath>,
    /// The complete split range, including attached paths.
    pub range: SrcRange,
}

/// A convergence point with exact edge references and an explicit destination.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphJoin {
    /// The optional name in the connector header.
    pub name: Option<String>,
    /// The source range of the authored name.
    pub name_range: Option<SrcRange>,
    /// Required join kind.
    pub kind: String,
    /// The source range of the kind name.
    pub kind_range: SrcRange,
    /// The incoming edges in authored order.
    pub inputs: Vec<GraphJoinInput>,
    /// Configuration properties separate from the destination vertex.
    pub props: Option<Vec<Attr>>,
    /// The body written after the join header.
    pub body: Option<Vec<Attr>>,
    /// The destination or outgoing branches of the firing.
    pub target: GraphJoinTarget,
    /// A typed delivery from this join to its destination.
    pub delivery: Option<(Vec<GraphHeader>, crate::model::Direction)>,
    /// The join range, including its destination.
    pub range: SrcRange,
}

/// Where a firing sends its output.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphJoinTarget {
    /// A single destination.
    Endpoint(Box<GraphVertex>),
    /// The output side of a transition.
    Branches(Box<GraphSplit>),
}

/// A vertex declaration or a reference to an existing graph element.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphVertex {
    /// A reference repeated for each bound index.
    Iteration(Vec<IndexBinding>, Expr),
    /// The open end of a graph entry or exit.
    Boundary,
    /// A new vertex with separate properties and content fields.
    Declaration(GraphVertexDecl),
    /// A graph reference expression, before its target is resolved.
    Reference(Expr),
}

/// An input to a join, either an existing edge or a new arc ending at the join.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphJoinInput {
    /// A reference to one existing input.
    Reference(Expr),
    /// A source and the edges connecting it to the join.
    Arc {
        /// The vertex where the input originates.
        source: Box<GraphVertex>,
        /// The edge headers in source order.
        edges: Vec<GraphHeader>,
    },
}

/// A typed vertex and its optional content body.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphVertexDecl {
    /// Vertices selected or declared inside a set.
    pub vertices: Vec<GraphVertex>,
    /// Paths declared inside a graph.
    pub paths: Vec<GraphPath>,
    /// References selected inside the vertex wrapper.
    pub members: Vec<Expr>,
    /// The authored name, kind and properties.
    pub header: GraphHeader,
    /// Content fields, distinct from properties.
    pub body: Option<Vec<Attr>>,
    /// The declaration range, including its body when present.
    pub range: SrcRange,
}

/// One inclusive integer dimension of an indexed name.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexBinding {
    /// Local variable read by this statement.
    pub variable: String,
    /// First and last values in ascending order, each a constant integer expression.
    pub bounds: (Expr, Expr),
    /// Source location including both brackets.
    pub range: SrcRange,
}

/// A typed graph element header.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphHeader {
    /// Dimensions generated by this named header.
    pub indices: Vec<IndexBinding>,
    /// The optional identifier or plain quoted name.
    pub name: Option<String>,
    /// The source range of the authored name.
    pub name_range: Option<SrcRange>,
    /// The required kind, before checking its contract.
    pub kind: String,
    /// The source range of the kind name.
    pub kind_range: SrcRange,
    /// Configuration fields, absent when no property object was written.
    pub props: Option<Vec<Attr>>,
    /// The body written after the header on an edge, split or join. A vertex keeps its body on its declaration.
    pub body: Option<Box<Vec<Attr>>>,
    /// The header range, excluding surrounding graph delimiters.
    pub range: SrcRange,
}

/// One connection step, possibly declaring multiple edges with the same endpoints.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphEdgeStep {
    /// Whether the edge points toward the preceding endpoint.
    pub backward: bool,
    /// Further connections sharing the source, from outermost to innermost.
    pub series: Vec<(Vec<GraphHeader>, crate::model::Direction)>,
    /// Authored edge headers in source order.
    pub edges: Vec<GraphHeader>,
    /// Whether the connection is directed or undirected.
    pub direction: crate::model::Direction,
    /// The destination declaration or reference.
    pub target: GraphVertex,
    /// The connector and destination range.
    pub range: SrcRange,
}

/// The graph boundary used for a reference expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphReferenceKind {
    /// Parentheses select a vertex.
    Vertex,
    /// Pipes select an edge, split or join.
    Edge,
}

/// The inclusive repetition bounds written on a pattern kind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatternCount {
    /// Minimum number of repetitions.
    pub min: u64,
    /// Maximum number of repetitions, when bounded.
    pub max: Option<u64>,
    /// The brackets and their contents.
    pub range: SrcRange,
}

/// How a pattern combines its paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// Match every path with shared bindings.
    All,
    /// Match each alternative independently.
    Any,
    /// Keep matches where every alternative is absent.
    None,
}

/// A group of paths matched against the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphPattern {
    /// How to combine the paths.
    pub kind: PatternKind,
    /// A name for the elements of this group.
    pub name: Option<String>,
    /// Inclusive bounds on repetitions.
    pub count: Option<PatternCount>,
    /// Properties that constrain the whole match.
    pub props: Vec<Attr>,
    /// The name selected after the closing slash.
    pub access: Option<String>,
    /// Paths in this group.
    pub paths: Vec<PatternPath>,
    /// The complete pattern range.
    pub range: SrcRange,
}

/// A path starts at a vertex or continues from its enclosing group.
#[derive(Debug, Clone, PartialEq)]
pub struct PatternPath {
    /// The explicit starting vertex.
    pub start: Option<GraphPatternVertex>,
    /// Steps in traversal order.
    pub parts: Vec<PatternPart>,
}

/// A connection or nested group along a path.
#[derive(Debug, Clone, PartialEq)]
pub enum PatternPart {
    /// One connection with a common destination.
    Step(GraphPatternStep),
    /// A nested pattern.
    Group(GraphPattern),
}

impl GraphPattern {
    pub(crate) fn names_path(&self, name: &str) -> bool {
        self.name.as_deref() == Some(name)
            || self
                .paths
                .iter()
                .flat_map(|p| &p.parts)
                .any(|part| matches!(part, PatternPart::Group(group) if group.names_path(name)))
    }

    pub(crate) fn declares(&self, name: &str, vertex: bool) -> bool {
        fn contains(n: &GraphPatternVertex, name: &str, vertex: bool) -> bool {
            match n {
                GraphPatternVertex::Set(members, _) => members.iter().any(|m| contains(m, name, vertex)),
                GraphPatternVertex::Constraint(c) => {
                    (c.wrapper == GraphReferenceKind::Vertex) == vertex && c.name.as_deref() == Some(name)
                }
                GraphPatternVertex::Reference(_) => false,
            }
        }
        let declared = |n: &GraphPatternVertex| contains(n, name, vertex);
        self.paths.iter().any(|p| {
            p.start.as_ref().is_some_and(declared)
                || p.parts.iter().any(|part| match part {
                    PatternPart::Group(group) => group.declares(name, vertex),
                    PatternPart::Step(step) => {
                        declared(&step.target) || !vertex && step.edges.iter().any(|e| e.name.as_deref() == Some(name))
                    }
                })
        })
    }
}

/// An endpoint or unordered vertex set in a graph pattern.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphPatternVertex {
    /// An unordered set of distinct vertices.
    Set(Vec<GraphPatternVertex>, SrcRange),
    /// A reference to an existing element.
    Reference(Expr),
    /// An endpoint matched by its boundary, kind and properties.
    Constraint(GraphPatternConstraint),
}

/// A kind and optional properties that constrain an existing graph element.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphPatternConstraint {
    /// The boundary around this constraint.
    pub wrapper: GraphReferenceKind,
    /// Whether only the declared kind can match.
    pub exact: bool,
    /// The kind token, excluding the exact-match marker.
    pub kind_range: SrcRange,
    /// Repetitions of this part of the pattern.
    pub count: Option<PatternCount>,
    /// The optional name bound to this matched element.
    pub name: Option<String>,
    /// The required vertex or edge kind.
    pub kind: String,
    /// Authored property constraints, without evaluating them.
    pub props: Option<Vec<Attr>>,
    /// The constraint range, excluding its surrounding delimiters.
    pub range: SrcRange,
}

/// A connection within a reference pattern.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphPatternStep {
    /// Traverse a directed edge from its target to its source.
    pub backward: bool,
    /// Edge constraints sharing the same endpoints.
    pub edges: Vec<GraphPatternConstraint>,
    /// Whether the connection is directed or undirected.
    pub direction: crate::model::Direction,
    /// The destination reference or constraint.
    pub target: GraphPatternVertex,
    /// The connection and destination range.
    pub range: SrcRange,
}

/// A parsed field assignment and its location in source.
#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    /// The key identifying this entry.
    pub key: String,
    /// The value expression to inspect or evaluate.
    pub value: Expr,
    /// The expression’s byte range in the original source.
    pub range: SrcRange,
}

/// An expression with its original source location, before type checking.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    /// The parsed expression form.
    pub kind: ExprKind,
    /// The expression’s byte range in the original source.
    pub range: SrcRange,
}

/// A field port and its optional data edge header.
#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    /// The wire kind, name and properties when a header is written.
    pub header: Option<GraphHeader>,
    /// The direction and contents of the port.
    pub direction: PortDirection,
}

/// The value a field sends or the source it receives from.
#[derive(Debug, Clone, PartialEq)]
pub enum PortDirection {
    /// Send the result of an expression.
    Give(Expr),
    /// Receive from the specified source.
    Take(Vec<PortSource>),
    /// Receive a value and offer it to later vertices.
    Relay(Vec<PortSource>),
}

/// The giver and field named by a take or relay.
#[derive(Debug, Clone, PartialEq)]
pub struct PortSource {
    /// The written wire to reuse for this input.
    pub wire: Option<Expr>,
    /// An explicit giver, or the preceding vertex on the control path.
    pub vertex: Option<Expr>,
    /// The field on that vertex.
    pub field: String,
}

/// The structure of an expression before names and types are checked.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// A port declared on a vertex body field.
    Port(Box<Port>),
    /// A path-pattern reference selecting an existing graph element.
    PatternRef(Box<GraphPattern>),
    /// An explicit graph reference whose identity is resolved later.
    GraphRef {
        /// The authored graph boundary.
        kind: GraphReferenceKind,
        /// A name or expression denoting the referenced element.
        target: Box<Expr>,
    },
    /// A graph member selected with a bracketed name after a dot.
    GraphMember {
        /// The written boundary of the selected member.
        kind: GraphReferenceKind,
        /// The graph value being qualified.
        target: Box<Expr>,
        /// The authored member name.
        name: String,
    },
    /// A string value.
    Str(String),
    /// Text containing interpolated values.
    Template(Vec<TemplatePart>),
    /// The numeric spelling from source, before conversion or range checks.
    Num(String),
    /// A boolean value.
    Bool(bool),
    /// An explicit null value.
    Null,
    /// An ordered collection.
    Array(Vec<Expr>),
    /// A collection of named entries.
    Object(Vec<ObjectItem>),
    /// A reference expression whose meaning depends on its context.
    Ref {
        /// Written path segments, without looking them up in a model.
        path: Vec<String>,
    },
    /// A function call.
    Func {
        /// The name written in source.
        name: String,
        /// Function arguments in source order.
        args: Vec<Expr>,
    },
    /// An element selection.
    Index {
        /// The value to index, slice, or inspect.
        target: Box<Expr>,
        /// The expression selecting an element.
        index: Box<Expr>,
    },
    /// A selection between optional bounds.
    Slice {
        /// The value to index, slice, or inspect.
        target: Box<Expr>,
        /// The inclusive lower bound, or `None` to start at the beginning.
        start: Option<Box<Expr>>,
        /// The exclusive upper bound, or `None` to continue to the end.
        end: Option<Box<Expr>>,
    },
    /// A collection expanded into its surrounding container.
    Spread(Box<Expr>),
    /// An entry that assigns a place inside the value its key names, as in `stock[item].count: 3`.
    Place {
        /// The place, written as a read of it.
        place: Box<Expr>,
        /// What the place is given.
        value: Box<Expr>,
    },
    /// A collection comprehension.
    For {
        /// Variable names introduced for each comprehension iteration.
        bindings: Vec<String>,
        /// The collection expression to iterate over.
        collection: Box<Expr>,
        /// An output key for an object comprehension, or `None` for an array.
        key: Option<Box<Expr>>,
        /// The expression evaluated for each iteration.
        body: Box<Expr>,
        /// The condition controlling this expression or branch.
        cond: Option<Box<Expr>>,
    },
    /// An operation with one operand.
    Unary {
        /// The operator applied to the operands.
        op: UnaryOp,
        /// The expression to which the operator applies.
        operand: Box<Expr>,
    },
    /// An operation with two operands.
    Binary {
        /// The operator applied to the operands.
        op: BinOp,
        /// The left operand.
        lhs: Box<Expr>,
        /// The right operand.
        rhs: Box<Expr>,
    },
    /// A conditional expression that evaluates only the selected branch.
    Cond {
        /// The condition controlling this expression or branch.
        cond: Box<Expr>,
        /// The expression evaluated when the condition is true.
        then: Box<Expr>,
        /// The expression evaluated when the condition is false.
        otherwise: Box<Expr>,
    },
}

/// A named object entry or a spread expression.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectItem {
    /// A named field assignment.
    Attr(Attr),
    /// A collection expanded into its surrounding container.
    Spread(Expr),
}

/// An operator applied to one expression.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum UnaryOp {
    /// Numeric negation.
    Neg,
    /// Boolean negation.
    Not,
}

impl fmt::Display for UnaryOp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Neg => "-",
            Self::Not => "!",
        })
    }
}

/// An operator applied to two expressions.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum BinOp {
    /// Inclusive integer interval.
    Interval,
    /// Addition.
    Add,
    /// Subtraction.
    Sub,
    /// Multiplication.
    Mul,
    /// Division.
    Div,
    /// Remainder.
    Rem,
    /// Equality.
    Eq,
    /// Inequality.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal to.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal to.
    Ge,
    /// Boolean conjunction with short-circuit evaluation.
    And,
    /// Boolean disjunction with short-circuit evaluation.
    Or,
}

impl fmt::Display for BinOp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Interval => "..",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::And => "&&",
            Self::Or => "||",
        })
    }
}
/// Literal text or an expression embedded in a parsed template.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplatePart {
    /// Literal text copied into the result.
    Lit(String),
    /// A reference expression whose meaning depends on its context.
    Ref {
        /// The expression embedded in the template.
        expr: Expr,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
}

impl Expr {
    /// Pairs an expression form with a source range without validating its meaning.
    pub fn new(kind: ExprKind, range: SrcRange) -> Self {
        Self { kind, range }
    }
}
