//! The resolved graph a source compiles into.
use crate::diag::{Diag, DiagPhase, Diags, SrcRange};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// A compiled graph with stable model-local identities and resolved references.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Number of user files at the start of the source list.
    pub user_sources: usize,
    /// The providers the module declares and the ones those stand on, by identifier.
    pub providers: Vec<String>,
    /// Source names indexed by source ranges, with user files first.
    pub sources: Vec<String>,
    /// Resolved kind schemas with inherited fields.
    pub kinds: Vec<Kind>,
    /// Kind names live separately from graph instance names.
    pub kind_names: BTreeMap<String, KindId>,
    /// Kind and schema definitions and the relationships written between them.
    pub definitions: Vec<DefinitionElement>,
    /// Definition names, including built-in relationship targets.
    pub definition_names: BTreeMap<String, Vec<DefinitionId>>,
    /// Resolved schemas with inherited entries.
    pub schemas: Vec<Schema>,
    /// Schema names share the kind namespace, so no name is in both maps.
    pub schema_names: BTreeMap<String, SchemaId>,
    /// Vertex definitions in declaration order.
    pub vertices: Vec<Vertex>,
    /// Directed and undirected connections.
    pub edges: Vec<Edge>,
    /// Split definitions and their attached continuations.
    pub splits: Vec<Split>,
    /// Explicit convergence definitions.
    pub joins: Vec<Join>,
    /// Transitions, each owning a join and a split.
    pub transitions: Vec<Transition>,
    /// Resolved subgraph memberships and structural validation policies.
    pub subgraphs: Vec<Subgraph>,
    /// Local names and statements of each graph vertex.
    pub graphs: BTreeMap<VertexId, GraphBody>,
    /// The graph that directly contains an element.
    pub containers: BTreeMap<ElementId, VertexId>,
    /// Authored root paths.
    pub paths: Vec<GraphPath>,
    /// Field and property expressions indexed by binding identity.
    pub bindings: Vec<Binding>,
    /// Resolved graph references with their use-site locations.
    pub refs: Vec<ResolvedRef>,
    /// The document-wide namespace shared by named graph elements.
    pub names: BTreeMap<String, ElementId>,
    /// For each vertex, the context keys that reach it and their suppliers.
    pub context: Vec<Vec<ContextSupply>>,
    /// The values elements supply for the context keys their kinds provide with a value.
    pub context_values: Vec<ContextValue>,
    /// Every context read with the element that owns it, in source order.
    pub context_reads: Vec<ContextRead>,
}

/// The contents of one graph vertex.
#[derive(Debug, Clone, Default)]
pub struct GraphBody {
    /// Names declared directly inside this graph.
    pub names: BTreeMap<String, ElementId>,
    /// Paths in their written order.
    pub paths: Vec<GraphPath>,
}

/// The value one element supplies for a context key.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ContextValue {
    /// The supplying element.
    pub owner: ElementId,
    /// Key name.
    pub key: String,
    /// The value expression, lowered as if written on the supplying element.
    pub binding: BindingId,
}

/// One read of a context key.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ContextRead {
    /// The element whose context is read.
    pub owner: ElementId,
    /// The key and any further path.
    pub path: Vec<String>,
    /// Source location of the read.
    pub range: SrcRange,
}

impl Model {
    /// The element a name stands for where `owner` is written: the nearest graph around it that
    /// declares the name, or the document root.
    pub fn lookup(&self, name: &str, owner: Option<ElementId>) -> Option<ElementId> {
        let mut scope = owner.and_then(|owner| {
            owner
                .vertex()
                .filter(|id| self.graphs.contains_key(id))
                .or_else(|| self.containers.get(&owner).copied())
        });
        while let Some(id) = scope {
            if let Some(member) = self.graphs[&id].names.get(name) {
                return Some(*member);
            }
            scope = self.containers.get(&ElementId::Vertex(id)).copied();
        }
        self.names.get(name).copied()
    }

    /// Whether a kind is `base` or derives from it.
    pub fn derives(&self, kind: &str, base: &str) -> bool {
        let mut name = kind;
        for _ in 0..=self.kinds.len() {
            if name == base {
                return true;
            }
            let Some(id) = self.kind_names.get(name) else { return false };
            name = &self.kinds[id.0].base;
        }
        false
    }
}

/// One context key that reaches a vertex.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ContextSupply {
    /// Key name.
    pub key: String,
    /// The nearest providing element on every path that carries the key.
    pub suppliers: Vec<ElementId>,
}

macro_rules! identity {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
        pub struct $name(pub usize);
    };
}
identity!(VertexId, "A vertex index within its owning model.");
identity!(EdgeId, "An edge index within its owning model.");
identity!(SplitId, "A split index within its owning model.");
identity!(JoinId, "A join index within its owning model.");
identity!(TransitionId, "A transition index within its owning model.");
identity!(BindingId, "A binding index within its owning model.");
identity!(RefId, "A reference index within its owning model.");

identity!(KindId, "A kind schema index within its owning model.");
identity!(SchemaId, "A schema index within its owning model.");

identity!(DefinitionId, "An element in the model's definition graph.");

/// An identity available to a pattern over definitions.
#[derive(Debug, Clone)]
pub enum DefinitionElement {
    /// A registered or authored kind.
    Kind(KindId),
    /// A language kind available as a named endpoint.
    Builtin(KindDef),
    /// An authored schema.
    Schema(SchemaId),
    /// The target of context relationships.
    Context,
    /// A relationship written on a definition.
    Relationship {
        /// The declared relationship kind.
        kind: String,
        /// The definition that declares this relationship.
        source: DefinitionId,
        /// The referenced definition.
        target: DefinitionId,
        /// The authored location.
        range: SrcRange,
    },
}

/// The graph construct described by a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Construct {
    /// A vertex.
    Vertex,
    /// An edge.
    Edge,
    /// A split.
    Split,
    /// A join.
    Join,
    /// A transition: a set of inputs that fires into a set of outputs.
    Transition,
}
impl Construct {
    /// The name of the graph construct.
    pub fn name(self) -> &'static str {
        match self {
            Self::Vertex => "vertex",
            Self::Edge => "edge",
            Self::Split => "split",
            Self::Join => "join",
            Self::Transition => "transition",
        }
    }
}

/// A schema value type independent of runtime evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    /// Any value.
    Any,
    /// A string.
    String,
    /// A number.
    Number,
    /// A boolean.
    Boolean,
    /// An array.
    Array,
    /// An object.
    Object,
}

impl FieldType {
    /// The type name used in a schema.
    pub fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Array => "array",
            Self::Object => "object",
        }
    }
}

/// One property or content field declared by a kind.
#[derive(Debug, Clone)]
pub struct FieldSchema {
    /// Field name.
    pub name: String,
    /// Accepted value type.
    pub ty: FieldType,
    /// Whether an instance must supply this field.
    pub required: bool,
    /// A constant fallback for omitted fields.
    pub default: Option<Value>,
    /// Optional role without an operation binding. Input roles retain runtime reads.
    pub role: Option<String>,
    /// Where the definition states the value of a computed field or a provided context key, when it does.
    pub value: Option<SrcRange>,
    /// Schema field location.
    pub range: SrcRange,
}

/// The orientation of an edge instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Direction {
    /// Ordered source and target endpoints.
    Directed,
    /// Unordered connectivity with stable authored left and right endpoints.
    Undirected,
}

/// Directions permitted by an edge kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Directions {
    /// Only directed connections.
    Directed,
    /// Only undirected connections.
    Undirected,
    /// Either orientation.
    Either,
}
impl Directions {
    /// Whether this kind permits an instance orientation.
    pub fn allows(self, direction: Direction) -> bool {
        self == Self::Either
            || matches!(
                (self, direction),
                (Self::Directed, Direction::Directed) | (Self::Undirected, Direction::Undirected)
            )
    }
}

/// When a subgraph's structural constraints must be checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationStage {
    /// Check the authored graph during compilation.
    Definition,
    /// A consumer must check each materialization group.
    Materialized,
    /// Both compilation and materialization checks are required.
    Both,
}

/// Which cycles a subgraph prohibits, independently of loop punctuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acyclic {
    /// Cycles are allowed.
    None,
    /// All selected edges must be directed and have no directed cycle.
    Directed,
    /// Ignore direction while preserving distinct edges.
    Underlying,
}

/// Required reachability within a subgraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    /// Disconnected components are allowed.
    None,
    /// Ignore direction when testing reachability.
    Weak,
    /// Respect direction, traversing undirected edges either way.
    Strong,
}

/// Inclusive nonnegative edge-count limits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DegreeBounds {
    /// Optional minimum.
    pub min: Option<usize>,
    /// Optional maximum.
    pub max: Option<usize>,
}

impl DegreeBounds {
    /// Whether a count lies within the bounds.
    pub fn allows(self, count: usize) -> bool {
        self.min.is_none_or(|min| count >= min) && self.max.is_none_or(|max| count <= max)
    }
}

/// A structural predicate on the selected vertices and edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphClass {
    /// Connected with no underlying cycle.
    Tree,
    /// No underlying cycle.
    Forest,
    /// Directed and acyclic.
    Dag,
    /// No loops or parallel edges.
    Simple,
    /// Simple undirected and adjacent at every distinct pair.
    Complete,
    /// Complete after forgetting direction, loops and parallel edges.
    UnderlyingComplete,
    /// Exactly one arc in each direction at every distinct pair.
    CompleteDigraph,
    /// Two independent parts.
    Bipartite,
    /// At most this many independent parts.
    Multipartite(u64),
}

impl GraphClass {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Tree => "tree",
            Self::Forest => "forest",
            Self::Dag => "dag",
            Self::Simple => "simple",
            Self::Complete | Self::UnderlyingComplete => "complete",
            Self::CompleteDigraph => "complete-digraph",
            Self::Bipartite => "bipartite",
            Self::Multipartite(_) => "multipartite",
        }
    }
}

/// A subgraph vertex's resolved selection and enforcement contract.
#[derive(Debug, Clone)]
pub struct Subgraph {
    /// The vertex kinds assigning each member to one part.
    pub partition: Vec<String>,
    /// The graph classes this selection must satisfy.
    pub classes: Vec<GraphClass>,
    /// The vertex carrying this configuration.
    pub vertex: VertexId,
    /// Explicit participating vertices, including isolated vertices.
    pub vertices: Vec<VertexId>,
    /// Explicit participating edges.
    pub edges: Vec<EdgeId>,
    /// Required validation stage.
    pub validate: ValidationStage,
    /// Cycle restriction.
    pub acyclic: Acyclic,
    /// Connectivity restriction.
    pub connected: Connectivity,
    /// Whether selected edges may connect a vertex to itself.
    pub self_loops: bool,
    /// Optional limit per endpoint pair and direction category.
    pub max_parallel: Option<usize>,
    /// Directed incoming degree bounds for every included vertex.
    pub indegree: DegreeBounds,
    /// Directed outgoing degree bounds for every included vertex.
    pub outdegree: DegreeBounds,
    /// Incident end bounds, counting every loop twice.
    pub degree: DegreeBounds,
}

/// A resolved user-defined kind.
#[derive(Debug, Clone)]
pub struct Kind {
    /// Declared kind name.
    pub name: String,
    /// Graph construct category.
    pub construct: Construct,
    /// Authored base name.
    pub base: String,
    /// Resolved base identity for a user-defined base.
    pub base_kind: Option<KindId>,
    /// Edge direction allowance, absent for other constructs.
    pub direction: Option<Directions>,
    /// Effective property schema, including inherited entries.
    pub props: Vec<FieldSchema>,
    /// Effective vertex content schema, including inherited entries.
    pub fields: Vec<FieldSchema>,
    /// Whether a vertex of this kind accepts content fields the kind does not declare.
    pub open: bool,
    /// Context keys an instance supplies to what it leads to, including inherited and attached schema entries.
    pub provides: Vec<FieldSchema>,
    /// Context keys an instance reads itself, including inherited and attached schema entries.
    pub requires: Vec<FieldSchema>,
    /// All schemas attached to this kind, including inherited schemas.
    pub schemas: Vec<SchemaId>,
    /// The kind as the language reads it: its description and its answer for each trait.
    pub def: KindDef,
    /// Declaration location.
    pub range: SrcRange,
}

/// An authored schema that kinds can attach.
#[derive(Debug, Clone)]
pub struct Schema {
    /// Declared schema name.
    pub name: String,
    /// The schema this one extends.
    pub base: Option<SchemaId>,
    /// Constructs whose kinds may have this schema.
    pub on: Vec<Construct>,
    /// Effective property schema, including entries of extended schemas.
    pub props: Vec<FieldSchema>,
    /// Effective vertex content schema, including entries of extended schemas.
    pub fields: Vec<FieldSchema>,
    /// Context keys a kind with this schema supplies to what it leads to.
    pub provides: Vec<FieldSchema>,
    /// Context keys a kind with this schema reads itself.
    pub requires: Vec<FieldSchema>,
    /// Definition location.
    pub range: SrcRange,
}

/// The traits a kind implements.
///
/// They are Rust traits and are never authored. A kind states its facts as data in a
/// [`Description`], and a trait method is for an answer that only code can give. They
/// sit in a module of their own because a trait and a model type can share a name.
pub mod traits {
    use crate::walking::{self, Arrival, Carry, Enabled, Instancing, Nesting, Routing, Site, Traversal};

    /// What every kind of element answers.
    pub trait Element: std::fmt::Debug + Send + Sync + 'static {
        /// Reports what this kind rejects about one element of it.
        ///
        /// Compilation calls this once for each element, after the checks of the kinds
        /// this one extends, so a kind writes only what it adds.
        fn check(&self, cx: &crate::Check<'_>) -> Result<(), crate::Diags> {
            let _ = cx;
            Ok(())
        }
    }

    /// An element a connection can point at.
    pub trait Endpoint: Element {
        /// Describes what control arriving at one element does.
        fn arrive(&self, site: &Site<'_>) -> Arrival {
            match site.above(|kind| &kind.endpoint) {
                Some((base, site)) => base.arrive(&site),
                None => walking::arrive(site),
            }
        }
    }

    /// An element that joins endpoints.
    pub trait Connector: Element {}

    /// An edge of the control flow graph: what runs after what.
    ///
    /// A method a kind leaves out is answered by the nearest kind above it that
    /// answers this trait itself, and by the language when there is none. The same
    /// holds for every trait below.
    pub trait Control: Connector {
        /// Describes what traversing one edge does: where it leads, under what
        /// guard, and whether it goes forward or loops back.
        fn traverse(&self, site: &Site<'_>) -> Traversal {
            match site.above(|kind| &kind.control) {
                Some((base, site)) => base.traverse(&site),
                None => walking::traverse(site),
            }
        }
    }

    /// An edge of the data flow graph: what value goes where.
    pub trait Data: Connector {
        /// Describes what one edge carries, and the field that takes it.
        fn carry(&self, site: &Site<'_>) -> Carry {
            match site.above(|kind| &kind.data) {
                Some((base, site)) => base.carry(&site),
                None => walking::carry(site),
            }
        }
    }

    /// An edge of the call graph: what runs inside what.
    pub trait Call: Connector {
        /// Describes which end of one edge runs inside the other.
        fn nest(&self, site: &Site<'_>) -> Nesting {
            match site.above(|kind| &kind.call) {
                Some((base, site)) => base.nest(&site),
                None => Nesting::Inside,
            }
        }
    }

    /// An edge that cancels pending work at its target.
    pub trait Cancel: Connector {}

    /// A connector that routes activity to its outgoing branches.
    pub trait Split: Connector {
        /// Describes which branches of one split are taken.
        fn route(&self, site: &Site<'_>) -> Routing {
            match site.above(|kind| &kind.split) {
                Some((base, site)) => base.route(&site),
                None => walking::route(site),
            }
        }

        /// Describes how many times one split takes its branches, when that is more than once.
        fn instances(&self, site: &Site<'_>) -> Option<Instancing> {
            match site.above(|kind| &kind.split) {
                Some((base, site)) => base.instances(&site),
                None => None,
            }
        }
    }

    /// A connector that determines when incoming arrivals enable its target.
    pub trait Join: Connector {
        /// Describes when one join has seen enough of its inputs to go on.
        fn enabled(&self, site: &Site<'_>) -> Enabled {
            match site.above(|kind| &kind.join) {
                Some((base, site)) => base.enabled(&site),
                None => walking::enabled(site),
            }
        }
    }

    /// A vertex that runs its contents as a scope.
    pub trait Container: Element {
        /// The boundary edges that start the scope.
        fn entries(&self, site: &Site<'_>) -> Vec<super::EdgeId>;
        /// The boundary edges that permit the graph to continue.
        fn exits(&self, site: &Site<'_>) -> Vec<super::EdgeId>;
        /// Whether the members are graphs that step together, as a composition, rather than paths started at entries.
        fn composes(&self) -> bool {
            false
        }
        /// Whether the vertex keeps what it holds through a run and is not walked: its fields and the
        /// states of its members are what the environment says they are when they are read.
        fn keeps(&self) -> bool {
            false
        }
        /// Combines member outputs in their occurrence order.
        fn gather(&self, outputs: Vec<walking::Datum>) -> walking::Datum {
            walking::Datum::Array(outputs)
        }
    }

    /// An element that picks elements that exist elsewhere, and does not hold them.
    pub trait Selection: Element {
        /// The elements one selection picks.
        fn members(&self, cx: &crate::Check<'_>) -> Result<super::Members, crate::Diags>;
    }
}
use traits::{Call, Connector, Control, Data, Element, Endpoint, Selection};

/// The elements a [`Selection`](traits::Selection) picks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Members {
    /// The selected vertices, in the order written.
    pub vertices: Vec<VertexId>,
    /// The selected edges, in the order written.
    pub edges: Vec<EdgeId>,
}

/// One of the three graphs laid over the same vertices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Flow {
    /// The control flow graph.
    Control,
    /// The data flow graph.
    Data,
    /// The call graph.
    Call,
}

/// A vertex whose participants attach through incidence edges.
#[derive(Clone, Copy, Debug)]
pub struct Participants;

/// The structural relationship a connector represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    /// The source contains the target.
    Contains,
    /// An endpoint participates in a relation.
    Incidence,
}

/// Every fact about a kind that is data.
///
/// The values are effective: what the kinds it extends declared is already merged in.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Description {
    /// The name an author writes.
    pub name: String,
    /// The building block the kind belongs to.
    pub construct: Construct,
    /// What the kind means, for the language reference.
    pub summary: String,
    /// Property schema.
    pub properties: Vec<FieldSchema>,
    /// Content field schema, for a vertex kind.
    pub fields: Vec<FieldSchema>,
    /// Whether an element accepts content fields the kind does not declare.
    pub open: bool,
    /// The directions an edge kind permits, absent for other building blocks.
    pub direction: Option<Directions>,
    /// Context keys an element supplies to what it leads to.
    pub provides: Vec<FieldSchema>,
    /// Context keys an element reads itself.
    pub requires: Vec<FieldSchema>,
    /// The flows an element refuses when a connector of that flow points at it.
    pub rejects: Vec<Flow>,
    /// The action kinds an element emits as a member of a composition.
    pub emits: Vec<String>,
    /// The action kinds an element accepts as a member of a composition.
    pub accepts: Vec<String>,
    /// The action kinds an element times as a member of a composition.
    pub times: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
enum EntryList {
    Property,
    Field,
    Provides,
    Requires,
}

// what a kind is made of, the builders fill one in and seal it
#[derive(Debug, Clone)]
pub(crate) struct KindParts {
    pub(crate) description: Description,
    pub(crate) base: Option<KindDef>,
    pub(crate) element: Option<Arc<dyn Element>>,
    pub(crate) endpoint: Option<Arc<dyn Endpoint>>,
    pub(crate) connector: Option<Arc<dyn Connector>>,
    pub(crate) control: Option<Arc<dyn Control>>,
    pub(crate) data: Option<Arc<dyn Data>>,
    pub(crate) call: Option<Arc<dyn Call>>,
    pub(crate) cancel: Option<Arc<dyn traits::Cancel>>,
    pub(crate) split: Option<Arc<dyn traits::Split>>,
    pub(crate) join: Option<Arc<dyn traits::Join>>,
    pub(crate) container: Option<Arc<dyn traits::Container>>,
    pub(crate) selection: Option<Arc<dyn Selection>>,
    // the join methods a builder answered with closures, which share one trait object
    pub(crate) routes: Routes,
    // whether the entry declared last is a property, and where it is
    last: Option<(EntryList, usize)>,
    annotations: BTreeMap<std::any::TypeId, Arc<dyn std::any::Any + Send + Sync>>,
    pub(crate) attached: Vec<String>,
    // Computed expressions are parsed in the provider's function namespace.
    pub(crate) expressions: BTreeMap<(bool, String), &'static str>,
}

type Answer<T> = Option<Arc<dyn Fn(&crate::walking::Site<'_>) -> T + Send + Sync>>;

// join methods written as closures, a method without one is answered by the kind above
#[derive(Clone, Default)]
pub(crate) struct Routes {
    pub(crate) route: Answer<crate::walking::Routing>,
    pub(crate) instances: Answer<Option<crate::walking::Instancing>>,
    pub(crate) enabled: Answer<crate::walking::Enabled>,
}

impl std::fmt::Debug for Routes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("routes")
    }
}

impl Element for Routes {}
impl Connector for Routes {}
impl traits::Split for Routes {
    fn route(&self, site: &crate::walking::Site<'_>) -> crate::walking::Routing {
        match (&self.route, site.above(|kind| &kind.split)) {
            (Some(route), _) => route(site),
            (None, Some((base, site))) => base.route(&site),
            (None, None) => crate::walking::route(site),
        }
    }

    fn instances(&self, site: &crate::walking::Site<'_>) -> Option<crate::walking::Instancing> {
        match (&self.instances, site.above(|kind| &kind.split)) {
            (Some(instances), _) => instances(site),
            (None, Some((base, site))) => base.instances(&site),
            (None, None) => None,
        }
    }
}

impl traits::Join for Routes {
    fn enabled(&self, site: &crate::walking::Site<'_>) -> crate::walking::Enabled {
        match (&self.enabled, site.above(|kind| &kind.join)) {
            (Some(enabled), _) => enabled(site),
            (None, Some((base, site))) => base.enabled(&site),
            (None, None) => crate::walking::enabled(site),
        }
    }
}

impl KindParts {
    // a kind with no base, which only the language makes
    pub(crate) fn root(construct: Construct) -> Self {
        Self {
            description: Description {
                name: construct.name().to_owned(),
                construct,
                summary: String::new(),
                properties: Vec::new(),
                fields: Vec::new(),
                open: true,
                direction: (construct == Construct::Edge).then_some(Directions::Either),
                provides: Vec::new(),
                requires: Vec::new(),
                rejects: Vec::new(),
                emits: Vec::new(),
                accepts: Vec::new(),
                times: Vec::new(),
            },
            base: None,
            element: None,
            endpoint: None,
            connector: None,
            control: None,
            data: None,
            call: None,
            cancel: None,
            split: None,
            join: None,
            container: None,
            selection: None,
            routes: Routes::default(),
            last: None,
            expressions: BTreeMap::new(),
            attached: Vec::new(),
            annotations: BTreeMap::new(),
        }
    }

    pub(crate) fn describe<T: Send + Sync + 'static>(&mut self, value: T) {
        self.annotations.insert(std::any::TypeId::of::<T>(), Arc::new(value));
    }

    // a kind that starts as its base: the same data and the same traits, under a new name
    pub(crate) fn extending(base: &KindDef, name: &str) -> Self {
        let mut parts = (*base.0).clone();
        parts.description.name = name.to_owned();
        parts.description.summary = String::new();
        // a kind's own check is added to its base's, never inherited as its own
        parts.element = None;
        // closures a base was built with are already in its join answer
        parts.routes = Routes::default();
        parts.base = Some(base.clone());
        parts.last = None;
        parts
    }

    fn entry(name: &str, ty: FieldType) -> FieldSchema {
        FieldSchema {
            name: name.to_owned(),
            ty,
            required: false,
            default: None,
            role: None,
            value: None,
            range: SrcRange::new(0, 0),
        }
    }

    // a redeclared entry replaces the inherited one in place
    fn declare(entries: &mut Vec<FieldSchema>, entry: FieldSchema) -> usize {
        match entries.iter().position(|existing| existing.name == entry.name) {
            Some(position) => {
                entries[position] = entry;
                position
            }
            None => {
                entries.push(entry);
                entries.len() - 1
            }
        }
    }

    pub(crate) fn summary(&mut self, text: &str) {
        self.description.summary = text.to_owned();
    }

    pub(crate) fn property(&mut self, name: &str, ty: FieldType) {
        let position = Self::declare(&mut self.description.properties, Self::entry(name, ty));
        self.last = Some((EntryList::Property, position));
    }

    pub(crate) fn field(&mut self, name: &str, ty: FieldType) {
        self.expressions.remove(&(false, name.to_owned()));
        let position = Self::declare(&mut self.description.fields, Self::entry(name, ty));
        self.last = Some((EntryList::Field, position));
    }

    pub(crate) fn property_schema(&mut self, schema: FieldSchema) {
        let position = Self::declare(&mut self.description.properties, schema);
        self.last = Some((EntryList::Property, position));
    }

    pub(crate) fn field_schema(&mut self, schema: FieldSchema) {
        self.expressions.remove(&(false, schema.name.clone()));
        let position = Self::declare(&mut self.description.fields, schema);
        self.last = Some((EntryList::Field, position));
    }

    pub(crate) fn provides_schema(&mut self, schema: FieldSchema) {
        self.expressions.remove(&(true, schema.name.clone()));
        let position = Self::declare(&mut self.description.provides, schema);
        self.last = Some((EntryList::Provides, position));
    }

    pub(crate) fn requires_schema(&mut self, schema: FieldSchema) {
        let position = Self::declare(&mut self.description.requires, schema);
        self.last = Some((EntryList::Requires, position));
    }

    // the property or field declared last, which `required` and `default` apply to
    pub(crate) fn last(&mut self) -> &mut FieldSchema {
        match self.last {
            Some((EntryList::Property, position)) => &mut self.description.properties[position],
            Some((EntryList::Field, position)) => &mut self.description.fields[position],
            Some((EntryList::Provides, position)) => &mut self.description.provides[position],
            Some((EntryList::Requires, position)) => &mut self.description.requires[position],
            None => panic!("declare a schema entry first"),
        }
    }

    pub(crate) fn value(&mut self, expression: &'static str) {
        let provided = match self.last {
            Some((EntryList::Field, _)) => false,
            Some((EntryList::Provides, _)) => true,
            _ => panic!("declare a field or provided context key first"),
        };
        let name = self.last().name.clone();
        self.expressions.insert((provided, name), expression);
    }

    pub(crate) fn provides(&mut self, key: &str, ty: FieldType) {
        self.expressions.remove(&(true, key.to_owned()));
        let position = Self::declare(&mut self.description.provides, Self::entry(key, ty));
        self.last = Some((EntryList::Provides, position));
    }

    pub(crate) fn requires(&mut self, key: &str, ty: FieldType) {
        let position = Self::declare(&mut self.description.requires, Self::entry(key, ty));
        self.last = Some((EntryList::Requires, position));
    }

    pub(crate) fn rejects(&mut self, flow: Flow) {
        if !self.description.rejects.contains(&flow) {
            self.description.rejects.push(flow);
        }
    }
}

/// A kind: built in, built by a provider, or authored.
///
/// This is a shared handle, so a clone is the same kind. It holds the kind's
/// [`Description`], the kind it extends, and its answer for each trait it has. A
/// trait a kind does not answer itself is answered by the kind it extends.
#[derive(Debug, Clone)]
pub struct KindDef(Arc<KindParts>);

impl KindDef {
    pub(crate) fn new(parts: KindParts) -> Self {
        Self(Arc::new(parts))
    }

    pub(crate) fn parts(&self) -> &KindParts {
        &self.0
    }

    /// The facts about this kind that are data.
    pub fn description(&self) -> &Description {
        &self.0.description
    }

    /// The name an author writes.
    pub fn name(&self) -> &str {
        &self.0.description.name
    }

    /// The kind this one extends, or nothing for one of the five roots.
    pub fn base(&self) -> Option<&KindDef> {
        self.0.base.as_ref()
    }

    /// Whether this kind is `base` or extends it, however far up.
    pub fn derives(&self, base: impl Into<KindDef>) -> bool {
        let base = base.into();
        let mut kind = Some(self);
        while let Some(found) = kind {
            if *found == base {
                return true;
            }
            kind = found.base();
        }
        false
    }

    pub(crate) fn derives_name(&self, name: &str) -> bool {
        std::iter::successors(Some(self), |kind| kind.base()).any(|kind| kind.name() == name)
    }

    /// The expression used to compute a field or a provided context key.
    pub fn expression(&self, field: &str, provided: bool) -> Option<&'static str> {
        self.0.expressions.get(&(provided, field.to_owned())).copied()
    }

    /// The reusable schemas this kind attaches, including inherited attachments.
    pub fn attachments(&self) -> &[String] {
        &self.0.attached
    }

    /// Whether this definition is admitted by a provider's declared base names.
    pub fn supported_by(&self, names: &[&str]) -> bool {
        let construct = self.description().construct.name();
        let mut next = Some(self);
        while let Some(kind) = next {
            if names.contains(&kind.name()) && (kind.name() != construct || kind == self) {
                return true;
            }
            next = kind.base();
        }
        false
    }

    /// Reads a typed description supplied by a builder. Derived kinds inherit it.
    pub fn detail<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.0.annotations.get(&std::any::TypeId::of::<T>())?.downcast_ref()
    }

    /// Whether an element of this kind accepts a connector of a flow pointing at it.
    ///
    /// A connector that belongs to none of the three flows is always accepted.
    pub fn accepts(&self, flow: Flow) -> bool {
        !self.0.description.rejects.contains(&flow)
    }

    /// This kind as an endpoint, when a connection can point at it.
    pub fn endpoint(&self) -> Option<&dyn Endpoint> {
        self.0.endpoint.as_deref()
    }

    /// This kind as a connector, when it joins endpoints.
    pub fn connector(&self) -> Option<&dyn Connector> {
        self.0.connector.as_deref()
    }

    /// This kind as an edge of the control flow graph.
    pub fn control(&self) -> Option<&dyn Control> {
        self.0.control.as_deref()
    }

    /// This kind as an edge of the data flow graph.
    pub fn data(&self) -> Option<&dyn Data> {
        self.0.data.as_deref()
    }

    /// This kind as an edge of the call graph.
    pub fn call(&self) -> Option<&dyn Call> {
        self.0.call.as_deref()
    }

    /// The cancellation capability of an edge.
    pub fn cancel(&self) -> Option<&dyn traits::Cancel> {
        self.0.cancel.as_deref()
    }

    /// The routing behavior of a split kind.
    pub fn split(&self) -> Option<&dyn traits::Split> {
        self.0.split.as_deref()
    }

    /// The arrival rule of a join kind.
    pub fn join(&self) -> Option<&dyn traits::Join> {
        self.0.join.as_deref()
    }

    /// The boundary and output behavior of a container.
    pub fn container(&self) -> Option<&dyn traits::Container> {
        self.0.container.as_deref()
    }

    /// This kind as a selection, when it picks elements that exist elsewhere.
    pub fn selection(&self) -> Option<&dyn Selection> {
        self.0.selection.as_deref()
    }

    /// Runs the check of every kind from the root down to this one and reports all they reject.
    pub fn check(&self, cx: &crate::Check<'_>) -> Result<(), Diags> {
        let mut errors = Vec::new();
        if let Some(base) = self.base()
            && let Err(diags) = base.check(cx)
        {
            errors.extend(diags);
        }
        if let Some(own) = &self.0.element
            && let Err(diags) = own.check(cx)
        {
            errors.extend(diags);
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}

/// Two handles are equal when they are the same kind, whatever their names.
impl PartialEq for KindDef {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for KindDef {}

macro_rules! built {
    ($name:ident, $construct:ident, $doc:literal) => {
        #[doc = $doc]
        ///
        /// It reads as a [`KindDef`]. The separate type lets a builder refuse a base
        /// of another building block before anything runs.
        #[derive(Debug, Clone)]
        pub struct $name(KindDef);

        impl $name {
            pub(crate) fn new(parts: KindParts) -> Self {
                assert_eq!(parts.description.construct, Construct::$construct);
                Self(KindDef::new(parts))
            }
        }

        impl std::ops::Deref for $name {
            type Target = KindDef;
            fn deref(&self) -> &KindDef {
                &self.0
            }
        }

        impl From<$name> for KindDef {
            fn from(kind: $name) -> Self {
                kind.0
            }
        }

        impl TryFrom<KindDef> for $name {
            type Error = KindDef;
            /// Succeeds when the kind belongs to this building block, and hands the kind back when it does not.
            fn try_from(kind: KindDef) -> Result<Self, KindDef> {
                if kind.description().construct == Construct::$construct {
                    Ok(Self(kind))
                } else {
                    Err(kind)
                }
            }
        }
    };
}
built!(VertexKind, Vertex, "A built vertex kind.");
built!(EdgeKind, Edge, "A built edge kind.");
built!(SplitKind, Split, "A built split kind.");
built!(JoinKind, Join, "A built join kind.");
built!(TransitionKind, Transition, "A built transition kind.");

/// The identity and category of a graph element.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ElementId {
    /// A vertex definition.
    Vertex(VertexId),
    /// An edge definition.
    Edge(EdgeId),
    /// All facets of one inline connection, from the first through the last.
    Connection(EdgeId, EdgeId),
    /// A split definition.
    Split(SplitId),
    /// A join definition.
    Join(JoinId),
}

impl ElementId {
    pub(crate) fn facets(facets: &[EdgeId]) -> Self {
        match facets {
            [one] => Self::Edge(*one),
            [first, .., last] => Self::Connection(*first, *last),
            [] => unreachable!("a connection has at least one facet"),
        }
    }

    /// The vertex this identity names, or nothing when it names another sort of element.
    pub fn vertex(self) -> Option<VertexId> {
        match self {
            Self::Vertex(vertex) => Some(vertex),
            _ => None,
        }
    }

    /// The vertex at an end of a connection, for a reader that only makes sense of vertices.
    ///
    /// # Panics
    ///
    /// When the endpoint names another kind of element.
    pub fn vertex_end(self) -> VertexId {
        self.vertex().expect("a vertex endpoint is required here")
    }
}

impl From<VertexId> for ElementId {
    fn from(vertex: VertexId) -> Self {
        Self::Vertex(vertex)
    }
}

/// An authored vertex with no domain-specific schema.
#[derive(Debug, Clone)]
pub struct Vertex {
    /// The vertices and edges selected in this vertex's wrapper.
    pub members: Members,
    /// The element's resolved definition.
    pub def: KindDef,
    /// Optional authored name.
    pub name: Option<String>,
    /// Open vertex-kind identifier.
    pub kind: String,
    /// Configuration properties.
    pub props: Vec<BindingId>,
    /// Content fields.
    pub fields: Vec<BindingId>,
    /// Full source location.
    pub range: SrcRange,
}

/// The fields connected by one wire of the data flow graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    /// The field whose value travels along this edge.
    pub give: BindingId,
    /// The receiving field.
    pub take: BindingId,
    /// The control edges whose arrivals select this giver for a take by name.
    pub arrivals: Vec<EdgeId>,
}

/// A connection between two existing endpoints.
#[derive(Debug, Clone)]
pub struct Edge {
    /// The port pair connected by this data edge.
    pub wire: Option<Wire>,
    /// The element's resolved definition.
    pub def: KindDef,
    /// Optional authored name.
    pub name: Option<String>,
    /// Open edge-kind identifier.
    pub kind: String,
    /// Instance orientation.
    pub direction: Direction,
    /// Source or authored left endpoint.
    pub source: ElementId,
    /// Target or authored right endpoint.
    pub target: ElementId,
    /// Configuration properties.
    pub props: Vec<BindingId>,
    /// The fields of an action, written in the edge body.
    pub fields: Vec<BindingId>,
    /// Owning split when declared in a split entry.
    pub split: Option<SplitId>,
    /// Source location of the edge header.
    pub range: SrcRange,
}

/// A typed graph split from one endpoint.
#[derive(Debug, Clone)]
pub struct Split {
    /// Identity in the compiled model.
    pub id: SplitId,
    /// The element's resolved definition.
    pub def: KindDef,
    /// Optional authored name.
    pub name: Option<String>,
    /// Authored kind, including the built-in kinds.
    pub kind: String,
    /// Source endpoint.
    pub source: ElementId,
    /// Configuration properties.
    pub props: Vec<BindingId>,
    /// Edge identities for each single-step branch.
    pub branches: Vec<Vec<EdgeId>>,
    /// Structurally attached sibling paths.
    pub continuations: Vec<GraphPath>,
    /// Source location.
    pub range: SrcRange,
}

/// Explicit convergence of the listed incoming edges.
#[derive(Debug, Clone)]
pub struct Join {
    /// The authored connector name.
    pub name: Option<String>,
    /// Identity in the compiled model.
    pub id: JoinId,
    /// The element's resolved definition.
    pub def: KindDef,
    /// Authored kind defining how incoming data is combined.
    pub kind: String,
    /// Exact incoming edge identities.
    pub inputs: Vec<EdgeId>,
    /// Configuration properties without an implied arrival policy.
    pub props: Vec<BindingId>,
    /// Destination endpoint.
    pub target: ElementId,
    /// Owning split for an attached join.
    pub split: Option<SplitId>,
    /// The transition this join is the input side of.
    pub transition: Option<TransitionId>,
    /// Source location.
    pub range: SrcRange,
}

/// A transition: inputs that fire together into a set of outputs.
///
/// Its input side is a join and its output side is a split, each of the kind
/// the transition's `join` and `split` properties name.
#[derive(Debug, Clone)]
pub struct Transition {
    /// The authored name.
    pub name: Option<String>,
    /// Identity in the compiled model.
    pub id: TransitionId,
    /// The element's resolved definition.
    pub def: KindDef,
    /// Authored kind.
    pub kind: String,
    /// The input side, which decides when the transition fires.
    pub join: JoinId,
    /// The output side, which routes each firing.
    pub split: SplitId,
    /// Source location.
    pub range: SrcRange,
}

/// A path retaining authoring structure without imposing runtime scheduling.
#[derive(Debug, Clone)]
pub struct GraphPath {
    /// Its initial authoring position.
    pub origin: PathOrigin,
    /// Connections and splits in source order.
    pub steps: Vec<PathStep>,
    /// Source location.
    pub range: SrcRange,
}

/// The start of a root or attached path.
#[derive(Debug, Clone)]
pub enum PathOrigin {
    /// The element at the start of the path.
    Element(ElementId),
    /// A selector attached to one split.
    Selector {
        /// The enclosing split.
        split: SplitId,
        /// The selected endpoint.
        target: ElementId,
    },
    /// A join destination.
    Join(JoinId),
}

/// One step through the authored graph.
#[derive(Debug, Clone)]
pub enum PathStep {
    /// One or more edges with common endpoints.
    Edges(Vec<EdgeId>),
    /// A split and its attached continuations.
    Split(SplitId),
    /// Sibling chains sharing the vertex reached so far as their origin.
    Arms(Vec<Vec<PathStep>>),
}

/// A property or content expression owned by a graph element.
#[derive(Debug, Clone)]
pub struct Binding {
    /// Owning graph identity.
    pub owner: ElementId,
    /// Whether this binding belongs to properties rather than content.
    pub property: bool,
    /// Field path, including nested keys when selected independently.
    pub path: Vec<String>,
    /// Declared schema type, also required of values supplied at runtime.
    pub ty: FieldType,
    /// Lowered expression, preserving dynamic evaluation.
    pub value: Value,
    /// Source location.
    pub range: SrcRange,
}

/// A graph-valued reference resolved without cloning its target.
#[derive(Debug, Clone)]
pub struct ResolvedRef {
    /// The selected graph definition.
    pub target: ElementId,
    /// The authored reference location.
    pub range: SrcRange,
}
/// An operator applied to one expression.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum UnaryOp {
    /// Numeric negation.
    Neg,
    /// Boolean negation.
    Not,
}

/// A field whose provider checks comparisons against object literals, including
/// comparisons of the difference between two such fields.
/// The provider validates the literal and evaluates the comparison in its own domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectComparison(pub &'static str);

/// An operator applied to two expressions.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum BinOp {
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

/// A compiled value or an expression left for a consumer to evaluate.
///
/// Compilation folds expressions whose values are known. References, random
/// functions, and expressions depending on runtime data remain represented here.
/// This type does not provide an evaluator.
#[derive(Debug, Clone)]
pub enum Value {
    /// A required value delivered for this instance field at runtime.
    Input {
        /// Destination binding identity.
        binding: BindingId,
        /// Type declared by the owning kind, or any for an open kind.
        ty: FieldType,
    },
    /// A destination field identity, without reading its value.
    FieldRef(BindingId),
    /// A string value.
    Str(String),
    /// Text containing interpolated values.
    Template(Template),
    /// A numeric value.
    Num(Number),
    /// A boolean value.
    Bool(bool),
    /// An explicit null value.
    Null,
    /// Context supplied for this graph element by an evaluator.
    Context {
        /// The element whose context is read.
        owner: ElementId,
        /// The authored path within that context.
        path: Vec<String>,
    },
    /// An ordered collection.
    Array(Array),
    /// A collection of named entries.
    Object(Object),
    /// A resolved field or variable binding and the location of this read.
    BindingRef(BindingId, SrcRange),
    /// A reference into the owning model's definition graph.
    DefinitionRef {
        /// The selected definition or relationship.
        target: DefinitionId,
        /// The expression that selected it.
        range: SrcRange,
    },
    /// A graph reference resolved through the owning model.
    GraphRef {
        /// The index of the resolved reference in [`Model::refs`].
        ref_id: RefId,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
    /// A function call.
    Func {
        /// The function and its arguments.
        func: Func,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
    /// An operation with one operand.
    Unary {
        /// The operator applied to the operands.
        op: UnaryOp,
        /// The expression to which the operator applies.
        operand: Box<Value>,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
    /// An operation with two operands.
    Binary {
        /// The operator applied to the operands.
        op: BinOp,
        /// The left operand.
        lhs: Box<Value>,
        /// The right operand.
        rhs: Box<Value>,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
    /// A conditional expression that evaluates only the selected branch.
    Cond {
        /// The condition controlling this expression or branch.
        cond: Box<Value>,
        /// The expression evaluated when the condition is true.
        then: Box<Value>,
        /// The expression evaluated when the condition is false.
        otherwise: Box<Value>,
    },
    /// An element selection.
    Index {
        /// The value to index, slice, or inspect.
        target: Box<Value>,
        /// The expression selecting an element.
        index: Box<Value>,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
    /// A selection between optional bounds.
    Slice {
        /// The value to index, slice, or inspect.
        target: Box<Value>,
        /// The inclusive lower bound, or `None` to start at the beginning.
        start: Option<Box<Value>>,
        /// The exclusive upper bound, or `None` to continue to the end.
        end: Option<Box<Value>>,
        /// The expression’s byte range in the original source.
        range: SrcRange,
    },
}
/// A validated function call whose result is computed by a consumer.
///
/// Argument structure is checked during compilation. Runtime values can still
/// cause failures such as an invalid index or numeric overflow.
#[derive(Debug, Clone)]
pub enum Func {
    /// Evaluate a step and its back-edge condition against completed occurrences.
    Repeat {
        /// Lexical owner of the history snapshot.
        scope: EdgeId,
        /// Value produced on each visit.
        body: Box<Value>,
        /// Whether to traverse the back edge.
        guard: Box<Value>,
        /// Maximum number of back-edge traversals.
        limit: Box<Value>,
    },
    /// Append a reduction to its input sequence, evaluating the sequence once.
    Fold {
        /// Lexical owner of accumulator and arrival.
        scope: JoinId,
        /// Values in declared order.
        items: Box<Value>,
        /// Starting value, including for an empty collection.
        initial: Box<Value>,
        /// Next accumulator expression.
        combine: Box<Value>,
    },
    /// Concatenate the arrays yielded by an each body, preserving item order.
    /// Lowered values use the split as the lexical owner of item, index and count.
    Collect {
        /// Identity of the iteration scope.
        scope: SplitId,
        /// A structural violation common to every instance, dormant for an empty collection.
        violation: Option<String>,
        /// Collection evaluated once at entry.
        items: Box<Value>,
        /// Array expression evaluated once per item.
        body: Box<Value>,
    },
    /// The integers in an inclusive interval, in ascending order.
    Sequence {
        /// The first integer.
        start: Box<Value>,
        /// The last integer.
        end: Box<Value>,
    },
    /// A call to a function a provider contributes.
    ///
    /// The language checks the arguments against the provider's descriptor and
    /// never folds the call. Its meaning belongs to the provider.
    Call {
        /// The function name, as the provider declares it.
        function: String,
        /// Arguments in authored order, including optional arguments when supplied.
        args: Vec<Value>,
        /// The result type the provider declares.
        returns: FieldType,
        /// The fields of the result the provider declares, when it declares any.
        shape: Option<ResultShape>,
    },
    /// One selected alternative.
    Choice(Vec<Value>),
    /// A uniform sample between numeric bounds.
    Range(Range),
    /// A sample selected using relative weights.
    Weighted(Vec<WeightedOption>),
    /// A normal distribution sample.
    Normal {
        /// The distribution mean.
        mean: f64,
        /// The distribution standard deviation.
        stddev: f64,
    },
    /// A lognormal distribution sample.
    Lognormal {
        /// The distribution median.
        median: f64,
        /// The standard deviation in logarithmic space.
        sigma: f64,
    },
    /// An exponential distribution sample.
    Exponential {
        /// The distribution mean.
        mean: f64,
    },
    /// A Pareto distribution sample.
    Pareto {
        /// The lower bound.
        min: f64,
        /// The Pareto shape parameter.
        shape: f64,
    },
    /// A beta distribution sample.
    Beta {
        /// The first beta distribution parameter.
        alpha: f64,
        /// The second beta distribution parameter.
        beta: f64,
    },
    /// A Poisson distribution sample.
    Poisson {
        /// The distribution mean.
        mean: f64,
    },
    /// A boolean sampled with the given probability.
    Chance {
        /// The probability of returning true.
        probability: f64,
    },
    /// Converts text to uppercase.
    Upper {
        /// The text expression to evaluate.
        text: Box<Value>,
    },
    /// Converts text to lowercase.
    Lower {
        /// The text expression to evaluate.
        text: Box<Value>,
    },
    /// Removes surrounding whitespace.
    Trim {
        /// The text expression to evaluate.
        text: Box<Value>,
    },
    /// Replaces matching text.
    Replace {
        /// The text expression to evaluate.
        text: Box<Value>,
        /// The text to replace.
        from: Box<Value>,
        /// The replacement text.
        to: Box<Value>,
    },
    /// Splits text using a separator.
    Split {
        /// The text expression to evaluate.
        text: Box<Value>,
        /// The separator used to split or join text.
        separator: Box<Value>,
    },
    /// Joins array elements using a separator.
    Join {
        /// The array expression to join.
        array: Box<Value>,
        /// The separator used to split or join text.
        separator: Box<Value>,
    },
    /// Substitutes named values into text.
    Render {
        /// The template to render.
        template: Box<Value>,
        /// The named scalar values.
        values: Box<Value>,
    },
    /// Joins nonempty text components.
    Compose {
        /// The text components, including optional nulls.
        array: Box<Value>,
        /// The separator between components.
        separator: Box<Value>,
    },
    /// Samples array positions without replacement in source order.
    Sample {
        /// The source array.
        array: Box<Value>,
        /// The number of positions to select.
        count: Box<Value>,
    },
    /// Tests whether the target contains a value.
    Contains {
        /// The value to index, slice, or inspect.
        target: Box<Value>,
        /// The value or text to search for.
        needle: Box<Value>,
    },
    /// Tests a text prefix.
    StartsWith {
        /// The text expression to evaluate.
        text: Box<Value>,
        /// The prefix to test.
        prefix: Box<Value>,
    },
    /// Tests a text suffix.
    EndsWith {
        /// The text expression to evaluate.
        text: Box<Value>,
        /// The suffix to test.
        suffix: Box<Value>,
    },
    /// Measures the length of a value.
    Len {
        /// The value to index, slice, or inspect.
        target: Box<Value>,
    },
    /// Interleaves literal pieces with evaluated arguments.
    Format {
        /// Literal text around each format argument. There is one more piece than argument.
        pieces: Vec<String>,
        /// Function arguments in source order.
        args: Vec<Value>,
    },
    /// Restricts a number to the supplied bounds.
    Clamp {
        /// The value expression to inspect or evaluate.
        value: Box<Value>,
        /// The lower bound.
        min: Box<Value>,
        /// The upper bound.
        max: Box<Value>,
    },
    /// Rounds a number to the nearest integer.
    Round {
        /// The value expression to inspect or evaluate.
        value: Box<Value>,
    },
    /// Rounds a number downward.
    Floor {
        /// The value expression to inspect or evaluate.
        value: Box<Value>,
    },
    /// Rounds a number upward.
    Ceil {
        /// The value expression to inspect or evaluate.
        value: Box<Value>,
    },
    /// Takes the absolute value.
    Abs {
        /// The value expression to inspect or evaluate.
        value: Box<Value>,
    },
    /// Finds the smallest argument.
    Min(Vec<Value>),
    /// Finds the largest argument.
    Max(Vec<Value>),
    /// Produces a UUID string.
    Uuid,
    /// Produces random hexadecimal text.
    Hex {
        /// The requested output length.
        length: usize,
    },
    /// Produces random alphanumeric text.
    Alphanum {
        /// The requested output length.
        length: usize,
    },
}

impl Value {
    /// Whether this value refers to an instance or definition in the graph.
    pub fn is_graph_reference(&self) -> bool {
        matches!(self, Self::GraphRef { .. } | Self::DefinitionRef { .. })
    }

    /// The expressions written directly inside this one, in the order written.
    ///
    /// A read of a binding has none: what the binding holds is another expression.
    pub fn operands(&self) -> Vec<&Value> {
        match self {
            Value::Input { .. }
            | Value::FieldRef(_)
            | Value::Str(_)
            | Value::Num(_)
            | Value::Bool(_)
            | Value::Null
            | Value::Context { .. }
            | Value::BindingRef(..)
            | Value::DefinitionRef { .. }
            | Value::GraphRef { .. } => Vec::new(),
            Value::Template(template) => (template.parts.iter())
                .filter_map(|part| match part {
                    Part::Dynamic(value) => Some(value),
                    _ => None,
                })
                .collect(),
            Value::Array(array) => (array.elem.iter())
                .map(|(ArrayElem::Item(value) | ArrayElem::Spread(value))| value)
                .collect(),
            Value::Object(object) => object.elem.iter().map(|field| &field.value).collect(),
            Value::Unary { operand, .. } => vec![operand],
            Value::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Value::Cond { cond, then, otherwise } => vec![cond, then, otherwise],
            Value::Index { target, index, .. } => vec![target, index],
            Value::Slice { target, start, end, .. } => {
                let mut operands: Vec<&Value> = vec![target];
                operands.extend(start.iter().chain(end).map(|bound| &**bound));
                operands
            }
            Value::Func { func, .. } => match func {
                Func::Call { args, .. } | Func::Format { args, .. } => args.iter().collect(),
                Func::Choice(values) | Func::Min(values) | Func::Max(values) => values.iter().collect(),
                Func::Weighted(options) => options.iter().map(|option| &option.value).collect(),
                Func::Range(_)
                | Func::Normal { .. }
                | Func::Lognormal { .. }
                | Func::Exponential { .. }
                | Func::Pareto { .. }
                | Func::Beta { .. }
                | Func::Poisson { .. }
                | Func::Chance { .. }
                | Func::Uuid
                | Func::Hex { .. }
                | Func::Alphanum { .. } => Vec::new(),
                Func::Upper { text } | Func::Lower { text } | Func::Trim { text } => vec![text],
                Func::Len { target: value }
                | Func::Round { value }
                | Func::Floor { value }
                | Func::Ceil { value }
                | Func::Abs { value } => vec![value],
                Func::Replace { text, from, to } => vec![text, from, to],
                Func::Repeat {
                    body: value,
                    guard: min,
                    limit: max,
                    ..
                }
                | Func::Fold {
                    items: value,
                    initial: min,
                    combine: max,
                    ..
                }
                | Func::Clamp { value, min, max } => vec![value, min, max],
                Func::Split {
                    text: first,
                    separator: second,
                }
                | Func::Join {
                    array: first,
                    separator: second,
                }
                | Func::Compose {
                    array: first,
                    separator: second,
                }
                | Func::Render {
                    template: first,
                    values: second,
                }
                | Func::Sample {
                    array: first,
                    count: second,
                }
                | Func::Collect {
                    items: first,
                    body: second,
                    ..
                }
                | Func::Sequence {
                    start: first,
                    end: second,
                }
                | Func::Contains {
                    target: first,
                    needle: second,
                }
                | Func::StartsWith {
                    text: first,
                    prefix: second,
                }
                | Func::EndsWith {
                    text: first,
                    suffix: second,
                } => vec![first, second],
            },
        }
    }

    /// The same values as [`Value::operands`], to change in place.
    pub fn operands_mut(&mut self) -> Vec<&mut Value> {
        match self {
            Value::Input { .. }
            | Value::FieldRef(_)
            | Value::Str(_)
            | Value::Num(_)
            | Value::Bool(_)
            | Value::Null
            | Value::Context { .. }
            | Value::BindingRef(..)
            | Value::DefinitionRef { .. }
            | Value::GraphRef { .. } => Vec::new(),
            Value::Template(template) => (template.parts.iter_mut())
                .filter_map(|part| match part {
                    Part::Dynamic(value) => Some(value),
                    _ => None,
                })
                .collect(),
            Value::Array(array) => (array.elem.iter_mut())
                .map(|(ArrayElem::Item(value) | ArrayElem::Spread(value))| value)
                .collect(),
            Value::Object(object) => object.elem.iter_mut().map(|field| &mut field.value).collect(),
            Value::Unary { operand, .. } => vec![operand],
            Value::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            Value::Cond { cond, then, otherwise } => vec![cond, then, otherwise],
            Value::Index { target, index, .. } => vec![target, index],
            Value::Slice { target, start, end, .. } => {
                let mut operands: Vec<&mut Value> = vec![target];
                operands.extend(start.iter_mut().chain(end.iter_mut()).map(|bound| &mut **bound));
                operands
            }
            Value::Func { func, .. } => match func {
                Func::Call { args, .. } | Func::Format { args, .. } => args.iter_mut().collect(),
                Func::Choice(values) | Func::Min(values) | Func::Max(values) => values.iter_mut().collect(),
                Func::Weighted(options) => options.iter_mut().map(|option| &mut option.value).collect(),
                Func::Range(_)
                | Func::Normal { .. }
                | Func::Lognormal { .. }
                | Func::Exponential { .. }
                | Func::Pareto { .. }
                | Func::Beta { .. }
                | Func::Poisson { .. }
                | Func::Chance { .. }
                | Func::Uuid
                | Func::Hex { .. }
                | Func::Alphanum { .. } => Vec::new(),
                Func::Upper { text } | Func::Lower { text } | Func::Trim { text } => vec![text],
                Func::Len { target: value }
                | Func::Round { value }
                | Func::Floor { value }
                | Func::Ceil { value }
                | Func::Abs { value } => vec![value],
                Func::Replace { text, from, to } => vec![text, from, to],
                Func::Repeat {
                    body: value,
                    guard: min,
                    limit: max,
                    ..
                }
                | Func::Fold {
                    items: value,
                    initial: min,
                    combine: max,
                    ..
                }
                | Func::Clamp { value, min, max } => vec![value, min, max],
                Func::Split {
                    text: first,
                    separator: second,
                }
                | Func::Join {
                    array: first,
                    separator: second,
                }
                | Func::Compose {
                    array: first,
                    separator: second,
                }
                | Func::Render {
                    template: first,
                    values: second,
                }
                | Func::Sample {
                    array: first,
                    count: second,
                }
                | Func::Collect {
                    items: first,
                    body: second,
                    ..
                }
                | Func::Sequence {
                    start: first,
                    end: second,
                }
                | Func::Contains {
                    target: first,
                    needle: second,
                }
                | Func::StartsWith {
                    text: first,
                    prefix: second,
                }
                | Func::EndsWith {
                    text: first,
                    suffix: second,
                } => vec![first, second],
            },
        }
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Str(value.to_owned())
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Num(Number::Int(value))
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Self::Num(Number::Float(value))
    }
}

/// One candidate value and its relative sampling weight.
#[derive(Debug, Clone)]
pub struct WeightedOption {
    /// The value expression to inspect or evaluate.
    pub value: Value,
    /// The relative sampling weight. Zero disables this candidate.
    pub weight: f64,
}

/// Inclusive bounds for an integer or floating-point sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Range {
    /// An integer value or integer bounds.
    Int {
        /// The lower bound.
        min: i64,
        /// The upper bound.
        max: i64,
    },
    /// A floating-point value or floating-point bounds.
    Float {
        /// The lower bound.
        min: f64,
        /// The upper bound.
        max: f64,
    },
}

/// Text interleaved with values to be resolved by a consumer.
#[derive(Debug, Clone)]
pub struct Template {
    /// Template parts in source order.
    pub parts: Vec<Part>,
}

/// One literal or evaluated part of a text template.
#[derive(Debug, Clone)]
pub enum Part {
    /// Literal text copied into the result.
    Lit(String),
    /// A resolved field or variable binding and the location of this read.
    BindingRef(BindingId),
    /// An expression whose interpolated value is checked at runtime.
    Dynamic(Value),
}

/// An integer or floating-point literal preserved by compilation.
#[derive(Debug, Clone)]
pub enum Number {
    /// An integer value or integer bounds.
    Int(i64),
    /// A floating-point value or floating-point bounds.
    Float(f64),
}

/// An ordered collection of values and runtime spreads.
#[derive(Debug, Clone)]
pub struct Array {
    /// Entries in source order.
    pub elem: Vec<ArrayElem>,
}
/// A single array value or a collection expanded into the array.
#[derive(Debug, Clone)]
pub enum ArrayElem {
    /// One value in an array.
    Item(Value),
    /// A collection expanded into its surrounding container.
    Spread(Value),
}

/// An ordered collection of named value expressions.
#[derive(Debug, Clone, Default)]
pub struct Object {
    /// Entries in source order.
    pub elem: Vec<ObjectField>,
}

/// A key and its compiled value expression.
#[derive(Debug, Clone)]
pub struct ObjectField {
    /// The key identifying this entry.
    pub key: String,
    /// The value expression to inspect or evaluate.
    pub value: Value,
}

/// What a provider declares: its identity, its kinds, its functions, and what it gives meaning to.
///
/// A provider fills in one value of this type. It holds no behavior, so a host can
/// compile and check source against a provider without running anything. The parts
/// of a provider that execute are defined by its consumers, outside this crate. That
/// includes what a function computes: a [`FunctionDesc`] says only how it is called.
///
/// A kind is supported when it is listed or derives from a listed kind. Listing a
/// construct root, such as `vertex`, supports that kind alone, since a kind derived
/// from a root is a new kind the provider knows nothing about. A context key is
/// supported when it is listed, or when a definition that provides the key supplies
/// its value, which needs no provider.
#[derive(Debug, Clone, Copy)]
pub struct ProviderSchema<'a> {
    /// A stable identifier, unique among providers.
    pub id: &'a str,
    /// The provider's name in diagnostics.
    pub name: &'a str,
    /// The provider's kinds, schemas and context keys, written in the language.
    ///
    /// Compilation supplies these in order, so a source range with source index
    /// `n + 1` lies in `definitions[n]`.
    pub definitions: &'a [crate::semantics::Source<'a>],
    /// Supported vertex kinds.
    pub vertices: &'a [&'a str],
    /// Supported edge kinds.
    pub edges: &'a [&'a str],
    /// Supported split kinds.
    pub splits: &'a [&'a str],
    /// Supported join kinds.
    pub joins: &'a [&'a str],
    /// Supported transition kinds.
    pub transitions: &'a [&'a str],
    /// Context keys the provider supplies.
    pub context: &'a [&'a str],
    /// Functions the provider contributes to expressions.
    ///
    /// A name is unique among them and is not the name of a built-in function.
    pub functions: &'a [FunctionDesc],
    /// Kinds the provider builds in Rust with [`ext`](crate::ext), each given by the function that returns it.
    ///
    /// Registered kinds supply their schema and behavior and can be bases for authored kinds.
    /// A built kind whose name one of the `definitions` also declares gives that
    /// definition its trait answers, and the definition gives the schema. The built
    /// kind is, or extends, the kind the definition extends. Each function returns
    /// the same kind every time it is called.
    pub kinds: &'a [fn() -> KindDef],
    /// The identifiers of the providers this one is built on.
    ///
    /// A module that declares this provider gets those as well, so an author writes
    /// one declaration. A host joins each of them beneath this one.
    pub requires: &'a [&'a str],
    /// The providers joined into this one, each with its identifier and how many of
    /// `definitions` and of `kinds` are its own, in the order they are listed.
    ///
    /// Empty when everything belongs to the provider `id` names. The identifier
    /// qualifies a kind, as in `world.sentence`.
    pub joined: &'a [JoinedProvider<'a>],
}

/// One of the providers joined into a schema, and which parts of the schema are its own.
#[derive(Debug, Clone, Copy)]
pub struct JoinedProvider<'a> {
    /// The provider's identifier, which a module declares it by.
    pub id: &'a str,
    /// How many of the schema's `definitions` are its own.
    pub definitions: usize,
    /// How many of the schema's `kinds` are its own.
    pub kinds: usize,
    /// How many of the schema's `functions` are its own.
    pub functions: usize,
    /// The providers it stands on, which a module that declares it gets as well.
    pub requires: &'a [&'a str],
}

/// A function a provider contributes, as the language sees it.
///
/// The language checks a call against this and leaves the call in the model as
/// [`Func::Call`]. It never evaluates or folds one.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct FunctionDesc {
    /// The name, syntax, summary, examples and rules, as for a built-in function.
    pub doc: crate::spec::FuncDesc,
    /// Parameters in order. A call supplies every parameter that is not optional,
    /// and optional parameters come last.
    pub params: &'static [ParamDesc],
    /// The type of the result, or any when it is known only on evaluation.
    pub returns: FieldType,
    /// The fields of the result, when reads into it can be typed before evaluation.
    pub shape: Option<ResultShape>,
}

/// What the result of a provider function contains.
///
/// A read into the result is typed from this, so a field of the wrong type is
/// reported at compilation. A field the shape does not list is typed on evaluation.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ResultShape {
    /// A value of one type.
    Scalar(FieldType),
    /// An object with the listed fields.
    Object(&'static [(&'static str, ResultShape)]),
    /// An array whose elements share a shape.
    Array(&'static ResultShape),
}

/// One parameter of a provider function.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ParamDesc {
    /// The parameter name in diagnostics.
    pub name: &'static str,
    /// The accepted types. An argument fed by context is checked on evaluation.
    pub accepts: &'static [FieldType],
    /// Whether null is accepted beside those types.
    pub nullable: bool,
    /// Whether a call may leave the argument out.
    pub optional: bool,
    /// Whether the argument must be a constant.
    pub constant: bool,
    /// Inclusive bounds a constant argument must be an integer within.
    pub bounds: Option<(i64, i64)>,
}

/// One call to a provider function, with the element whose value contains it.
#[derive(Debug, Clone, Copy)]
pub struct CallSite<'m> {
    /// The element that owns the field or property the call is written in.
    pub owner: ElementId,
    /// The function name.
    pub function: &'m str,
    /// Arguments in authored order.
    pub args: &'m [Value],
    /// Source location of the call.
    pub range: SrcRange,
}

pub(crate) fn expression_sources(kinds: &[fn() -> KindDef]) -> Vec<crate::semantics::Source<'static>> {
    let mut sources = Vec::new();
    for make in kinds {
        for &text in make().parts().expressions.values() {
            if !sources
                .iter()
                .any(|source: &crate::semantics::Source<'_>| source.text == text)
            {
                sources.push(crate::semantics::Source {
                    name: "<provider expression>",
                    text,
                });
            }
        }
    }
    sources
}

impl<'a> ProviderSchema<'a> {
    /// Returns a provider source using a source index from a module of user files.
    pub fn module_definition(&self, user_files: usize, source: usize) -> Option<crate::semantics::Source<'a>> {
        self.definition(source.checked_sub(user_files)? + 1)
    }

    /// Returns the definition source a single-file compilation refers to.
    ///
    /// Index zero is the user's source. Definition sources come next, followed by built kind expressions.
    pub fn definition(&self, source: usize) -> Option<crate::semantics::Source<'a>> {
        let index = source.checked_sub(1)?;
        self.definitions.get(index).copied().or_else(|| {
            expression_sources(self.kinds)
                .get(index.checked_sub(self.definitions.len())?)
                .copied()
        })
    }
}

impl Model {
    /// Returns every call to a provider function, in binding order.
    pub fn calls(&self) -> Vec<CallSite<'_>> {
        fn walk<'m>(value: &'m Value, owner: ElementId, found: &mut Vec<CallSite<'m>>) {
            if let Value::Func {
                func: Func::Call { function, args, .. },
                range,
            } = value
            {
                found.push(CallSite {
                    owner,
                    function,
                    args,
                    range: *range,
                });
            }
            for operand in value.operands() {
                walk(operand, owner, found);
            }
        }
        let mut found = Vec::new();
        for binding in &self.bindings {
            walk(&binding.value, binding.owner, &mut found);
        }
        found
    }

    /// Reports every listed element whose kind a provider does not support, and
    /// every context read of those elements that nothing supplies.
    ///
    /// The elements are the ones the provider would walk. Other elements of the
    /// model may belong to another provider and are left alone.
    pub fn unsupported(&self, provider: &ProviderSchema, elements: &[ElementId]) -> Diags {
        let model = self;
        let mut diags = Vec::new();
        for element in elements {
            let (construct, kind, range, supported) = match *element {
                ElementId::Connection(_, _) => continue,
                ElementId::Vertex(id) => (
                    "vertex",
                    &model.vertices[id.0].kind,
                    model.vertices[id.0].range,
                    provider.vertices,
                ),
                ElementId::Edge(id) => ("edge", &model.edges[id.0].kind, model.edges[id.0].range, provider.edges),
                ElementId::Split(id) => ("split", &model.splits[id.0].kind, model.splits[id.0].range, provider.splits),
                ElementId::Join(id) => ("join", &model.joins[id.0].kind, model.joins[id.0].range, provider.joins),
            };
            if !model.kind_of(*element).supported_by(supported) {
                diags.push(Diag {
                    when: DiagPhase::Validation,
                    what: format!("{construct} kind `{kind}` is not supported by {}", provider.name),
                    r#where: range,
                });
            }
            if let ElementId::Join(id) = *element
                && let Some(transition) = model.joins[id.0].transition.map(|id| &model.transitions[id.0])
                && !transition.def.supported_by(provider.transitions)
            {
                diags.push(Diag {
                    when: DiagPhase::Validation,
                    what: format!("transition kind `{}` is not supported by {}", transition.kind, provider.name),
                    r#where: transition.range,
                });
            }
        }
        for read in &model.context_reads {
            let Some(key) = read.path.first() else { continue };
            if !elements.contains(&read.owner) || provider.context.contains(&key.as_str()) {
                continue;
            }
            // a definition that provides the key with a value supplies it without a provider
            let supplied = match read.owner {
                ElementId::Vertex(vertex) => (model.context.get(vertex.0).into_iter().flatten())
                    .filter(|supply| &supply.key == key)
                    .flat_map(|supply| &supply.suppliers)
                    .any(|supplier| (model.context_values.iter()).any(|value| &value.key == key && value.owner == *supplier)),
                _ => false,
            };
            if !supplied {
                diags.push(Diag {
                    when: DiagPhase::Validation,
                    what: format!("context key `{key}` is not supplied by {}", provider.name),
                    r#where: read.range,
                });
            }
        }
        diags.sort_by_key(|diag| (diag.r#where.source, diag.r#where.start));
        diags
    }
}

// ---- composition ----
//
// The model is interface automata (de Alfaro and Henzinger). A member of a
// composition is a graph read as an automaton: its vertices are states, an edge
// whose kind extends `action` is emitted or accepted as the member's kind says,
// and every other edge of the control flow graph is a step of the member's own.
// An action one member emits and another accepts is shared, and both take it at
// once. A state where a member emits a shared action the other cannot accept is
// illegal. A member that is itself a composition is laid out as its own members,
// which composition being associative allows.
//
// A member may also time an action, as a component cooperates on an activity it
// does not perform in a stochastic process algebra. The action then happens only
// where the member that times it has an edge for it, and that member moves with
// it. Timing an action is no part in it: the action is not hidden by being timed.

/// What an edge of a member is to the composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A step of the member's own.
    Internal,
    /// An action the member emits.
    Emit,
    /// An action the member accepts.
    Accept,
    /// An action of other members that the member times.
    Time,
}

/// One edge out of a state of a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// The edge.
    pub edge: EdgeId,
    /// What the edge is to the composition.
    pub role: Role,
    /// The state the edge leads to.
    pub to: VertexId,
}

/// One member of a composition, read as an automaton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The member graph.
    pub graph: VertexId,
    /// The compositions the member sits in, the outermost first.
    pub holders: Vec<VertexId>,
    /// The entry edge.
    pub entry: EdgeId,
    /// The state the member starts in.
    pub start: VertexId,
    /// The states, in the order written.
    pub states: Vec<VertexId>,
    /// The edges out of each state, in the order written.
    pub moves: BTreeMap<VertexId, Vec<Move>>,
    /// The states the member can finish in.
    pub exits: BTreeSet<VertexId>,
    /// Every action kind the member emits.
    pub emits: BTreeSet<String>,
    /// Every action kind the member accepts.
    pub accepts: BTreeSet<String>,
    /// Every action kind the member times.
    pub times: BTreeSet<String>,
    // for each action kind the member emits, the member that accepts it, or nothing when it leaves the composition
    pub(crate) partners: BTreeMap<String, usize>,
    // for each action kind the member emits, the members that time it, one in each composition around it at most
    pub(crate) timers: BTreeMap<String, Vec<usize>>,
}

impl Member {
    /// Whether the member only times what the others do. Such a member does not
    /// hold a composition open, so it needs no exit.
    pub fn passive(&self) -> bool {
        self.emits.is_empty() && self.accepts.is_empty() && !self.times.is_empty()
    }
}

/// A composition laid out as its members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The composition.
    pub composition: VertexId,
    /// The members. A member that is a composition is replaced by its own members.
    pub members: Vec<Member>,
    /// The action kinds the composition emits to what is outside it.
    pub emits: BTreeSet<String>,
    /// The action kinds the composition accepts from what is outside it.
    pub accepts: BTreeSet<String>,
}

impl Layout {
    /// The member that accepts an action a member emits, or nothing when the action leaves the composition.
    pub fn partner(&self, member: usize, action: &str) -> Option<usize> {
        self.members[member].partners.get(action).copied()
    }

    /// The edges by which a member accepts an action from a state.
    pub fn accepting(&self, model: &Model, member: usize, state: VertexId, action: &str) -> Vec<&Move> {
        (self.members[member].moves.get(&state).into_iter().flatten())
            .filter(|step| step.role == Role::Accept && model.derives(action, &model.edges[step.edge.0].kind))
            .collect()
    }

    /// The members that time an action a member emits, the one nearest to it first.
    pub fn timers(&self, member: usize, action: &str) -> &[usize] {
        self.members[member].timers.get(action).map_or(&[], Vec::as_slice)
    }

    /// The edges by which a member times an action from a state.
    pub fn timing(&self, model: &Model, member: usize, state: VertexId, action: &str) -> Vec<&Move> {
        (self.members[member].moves.get(&state).into_iter().flatten())
            .filter(|step| step.role == Role::Time && model.derives(action, &model.edges[step.edge.0].kind))
            .collect()
    }

    /// Where the members stand after one of them takes a step of its own, once for each
    /// way the others can go with it: the member that accepts an action and the member
    /// members that time it. Nothing when one of those has no edge for the action where it is.
    pub fn after(&self, model: &Model, state: &[VertexId], member: usize, step: &Move) -> Vec<Vec<VertexId>> {
        let mut moved = state.to_vec();
        moved[member] = step.to;
        let mut reached = vec![moved];
        if step.role != Role::Emit {
            return reached;
        }
        let action = &model.edges[step.edge.0].kind;
        let accepts =
            (self.partner(member, action)).map(|partner| (partner, self.accepting(model, partner, state[partner], action)));
        let times = (self.timers(member, action).iter()).map(|&timer| (timer, self.timing(model, timer, state[timer], action)));
        for (other, ways) in accepts.into_iter().chain(times) {
            reached = (reached.iter())
                .flat_map(|before| {
                    ways.iter().map(|way| {
                        let mut both = before.clone();
                        both[other] = way.to;
                        both
                    })
                })
                .collect();
        }
        reached
    }

    /// Whether an edge accepts an action that can come from outside the composition.
    pub fn open(&self, model: &Model, step: &Move) -> bool {
        step.role == Role::Accept && (self.accepts.iter()).any(|action| model.derives(action, &model.edges[step.edge.0].kind))
    }

    /// The compositions that see an action: those that hold its emitter or its
    /// acceptor, from the innermost that holds both down. An action that leaves
    /// is seen by every composition around its emitter.
    pub fn witnesses(&self, emitter: usize, acceptor: Option<usize>) -> Vec<VertexId> {
        let from = &self.members[emitter].holders;
        let Some(acceptor) = acceptor else { return from.clone() };
        let to = &self.members[acceptor].holders;
        let shared = from.iter().zip(to).take_while(|(a, b)| a == b).count();
        let mut seen: Vec<VertexId> = from[shared.saturating_sub(1)..].to_vec();
        seen.extend(to[shared..].iter().copied());
        seen
    }

    /// The direct member of a composition that holds a member of the layout.
    pub fn within(&self, model: &Model, composition: VertexId, member: usize) -> VertexId {
        let mut at = self.members[member].graph;
        while let Some(&holder) = model.containers.get(&ElementId::Vertex(at)) {
            if holder == composition {
                break;
            }
            at = holder;
        }
        at
    }

    /// Whether the members take turns: no reachable state leaves two members a step
    /// of their own to take. Guards are taken to hold.
    pub fn takes_turns(&self, model: &Model) -> bool {
        let start: Vec<VertexId> = self.members.iter().map(|member| member.start).collect();
        let mut seen = BTreeSet::from([start.clone()]);
        let mut pending = vec![start];
        while let Some(state) = pending.pop() {
            let mut movers = 0;
            for (index, member) in self.members.iter().enumerate() {
                let steps = member.moves.get(&state[index]).into_iter().flatten();
                let mut moves = false;
                for step in steps.filter(|step| matches!(step.role, Role::Internal | Role::Emit)) {
                    let next = self.after(model, &state, index, step);
                    moves |= !next.is_empty();
                    for after in next {
                        if seen.insert(after.clone()) {
                            pending.push(after);
                        }
                    }
                }
                movers += usize::from(moves);
            }
            if movers > 1 {
                return false;
            }
        }
        true
    }
}

impl Model {
    /// Whether a vertex is a composition.
    pub fn composes(&self, vertex: VertexId) -> bool {
        (self.vertices[vertex.0].def.container()).is_some_and(|container| container.composes())
    }

    /// The composition a vertex is a member of.
    pub fn composition_of(&self, vertex: VertexId) -> Option<VertexId> {
        (self.containers.get(&ElementId::Vertex(vertex)).copied()).filter(|&holder| self.composes(holder))
    }

    /// The name an author gave a vertex, or its kind.
    pub fn label(&self, vertex: VertexId) -> &str {
        let vertex = &self.vertices[vertex.0];
        vertex.name.as_deref().unwrap_or(&vertex.kind)
    }
}
