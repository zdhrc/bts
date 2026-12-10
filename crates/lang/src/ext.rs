//! Builders that make kinds.
//!
//! A provider defines its kinds in Rust with these, and the language makes its own
//! [built-in kinds](crate::kinds) the same way. There is one opener for each building
//! block: [`vertex`], [`edge`], [`split`] and [`join`]. An opener names the kind, and
//! the only thing to do next is say what it extends. The kind starts as its base, with
//! the same data and the same traits, and the builder states what it adds or changes.
//!
//! ```
//! use bts_lang::ext::edge;
//! use bts_lang::{FieldType, kinds};
//!
//! let escalates = edge("escalates")
//!     .extends(kinds::Control)
//!     .summary("Progression to a more senior step.")
//!     .property("severity", FieldType::Number)
//!     .required()
//!     .build();
//! let pages = edge("pages").extends(escalates.clone()).build();
//!
//! assert!(pages.derives(kinds::Control));
//! assert!(pages.control().is_some());
//! assert_eq!(pages.description().properties.last().unwrap().name, "severity");
//! ```
//!
//! A base of another building block is refused before anything runs.
//!
//! ```compile_fail
//! use bts_lang::{ext::vertex, kinds};
//!
//! vertex("escalates").extends(kinds::Control);
//! ```
//!
//! So is a kind that extends nothing.
//!
//! ```compile_fail
//! use bts_lang::ext::vertex;
//!
//! vertex("escalates").build();
//! ```
use crate::model::traits::{Call, Connector, Control, Data, Element, Endpoint, Join, Selection, Split};
use crate::model::{
    Directions, EdgeKind, FieldSchema, FieldType, Flow, JoinKind, KindParts, SplitKind, TransitionKind, Value, VertexKind,
};
use crate::walking::{Arrival, Carry, Enabled, Instancing, Nesting, Routing, Site, Traversal};
use crate::{Check, Diags};
use std::sync::Arc;

// a check written as a closure, standing in for a type that implements the trait
struct Checks<F>(F);

impl<F> std::fmt::Debug for Checks<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("check")
    }
}

impl<F> Element for Checks<F>
where
    F: Fn(&Check<'_>) -> Result<(), Diags> + Send + Sync + 'static,
{
    fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
        (self.0)(cx)
    }
}

// what arriving does, written as a closure
struct Arrives<F>(F);

impl<F> std::fmt::Debug for Arrives<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("arrive")
    }
}

impl<F: Send + Sync + 'static> Element for Arrives<F> {}

impl<F> Endpoint for Arrives<F>
where
    F: Fn(&Site<'_>) -> Arrival + Send + Sync + 'static,
{
    fn arrive(&self, site: &Site<'_>) -> Arrival {
        (self.0)(site)
    }
}

macro_rules! builder {
    ($open:ident, $named:ident, $builder:ident, $built:ident, $block:literal) => {
        #[doc = concat!("Names a new ", $block, " kind. Say what it extends next.")]
        pub fn $open(name: &str) -> $named {
            $named(name.to_owned())
        }

        #[doc = concat!("A ", $block, " kind that has a name and nothing else yet.")]
        #[derive(Debug)]
        pub struct $named(String);

        impl $named {
            #[doc = concat!("The ", $block, " kind this one is built on: a built-in or one a builder made.")]
            ///
            /// The new kind starts with everything its base has.
            pub fn extends(self, base: impl Into<$built>) -> $builder {
                $builder(KindParts::extending(&base.into(), &self.0))
            }
        }

        #[doc = concat!("States what a ", $block, " kind adds to its base.")]
        #[derive(Debug)]
        pub struct $builder(KindParts);

        impl $builder {
            /// What the kind means, for the language reference.
            pub fn summary(mut self, text: &str) -> Self {
                self.0.summary(text);
                self
            }

            /// Supplies a typed description for consumers. A derived kind can replace it.
            pub fn describes<T: Send + Sync + 'static>(mut self, value: T) -> Self {
                self.0.describe(value);
                self
            }

            /// Attaches a reusable schema from the provider's definition sources.
            pub fn has(mut self, name: &str) -> Self {
                self.0.attached.push(name.to_owned());
                self
            }

            /// Declares a property. One the base declared is replaced.
            pub fn property(mut self, name: &str, ty: FieldType) -> Self {
                self.0.property(name, ty);
                self
            }

            /// Makes the entry just declared one an element must supply.
            ///
            /// # Panics
            ///
            /// When no property or field was declared before it.
            pub fn required(mut self) -> Self {
                self.0.last().required = true;
                self
            }

            /// Gives the entry just declared a value for when an element leaves it out.
            ///
            /// # Panics
            ///
            /// When no property or field was declared before it.
            pub fn default(mut self, value: impl Into<Value>) -> Self {
                self.0.last().default = Some(value.into());
                self
            }

            /// Computes the preceding field or provided context key from a bts expression.
            ///
            /// # Panics
            ///
            /// When the preceding entry is neither a field nor a provided key.
            pub fn value(mut self, expression: &'static str) -> Self {
                self.0.value(expression);
                self
            }

            /// Declares a property from a whole schema entry, as an authored definition does.
            pub fn property_schema(mut self, schema: FieldSchema) -> Self {
                self.0.property_schema(schema);
                self
            }

            /// Declares a provided context key from a whole schema entry.
            pub fn provides_schema(mut self, schema: FieldSchema) -> Self {
                self.0.provides_schema(schema);
                self
            }

            /// Declares a required context key from a whole schema entry.
            pub fn requires_schema(mut self, schema: FieldSchema) -> Self {
                self.0.requires_schema(schema);
                self
            }

            /// Declares a context key an element supplies to what it leads to.
            pub fn provides(mut self, key: &str, ty: FieldType) -> Self {
                self.0.provides(key, ty);
                self
            }

            /// Declares a context key an element reads itself.
            pub fn requires(mut self, key: &str, ty: FieldType) -> Self {
                self.0.requires(key, ty);
                self
            }

            /// Refuses connectors of a flow that point at an element of this kind.
            pub fn rejects(mut self, flow: Flow) -> Self {
                self.0.rejects(flow);
                self
            }

            /// What this kind rejects about an element, beyond what its base rejects.
            pub fn check(self, check: impl Fn(&Check<'_>) -> Result<(), Diags> + Send + Sync + 'static) -> Self {
                self.element(Checks(check))
            }

            /// Answers [`Element`] for this kind with a type that implements it.
            pub fn element(mut self, answers: impl Element) -> Self {
                self.0.element = Some(Arc::new(answers));
                self
            }

            /// Answers [`Endpoint`] for this kind with a type that implements it.
            pub fn endpoint(mut self, answers: impl Endpoint) -> Self {
                self.0.endpoint = Some(Arc::new(answers));
                self
            }

            /// Says what control arriving at an element of this kind does.
            pub fn arrive(self, arrive: impl Fn(&Site<'_>) -> Arrival + Send + Sync + 'static) -> Self {
                self.endpoint(Arrives(arrive))
            }

            /// Makes the kind.
            pub fn build(self) -> $built {
                $built::new(self.0)
            }
        }
    };
}
builder!(vertex, NamedVertex, VertexBuilder, VertexKind, "vertex");
builder!(edge, NamedEdge, EdgeBuilder, EdgeKind, "edge");
builder!(split, NamedSplit, SplitBuilder, SplitKind, "split");
builder!(join, NamedJoin, JoinBuilder, JoinKind, "join");
builder!(transition, NamedTransition, TransitionBuilder, TransitionKind, "transition");

impl VertexBuilder {
    /// Declares a content field. One the base declared is replaced.
    pub fn field(mut self, name: &str, ty: FieldType) -> Self {
        self.0.field(name, ty);
        self
    }

    /// Assigns a role to the preceding schema entry.
    pub fn role(mut self, role: &str) -> Self {
        self.0.last().role = Some(role.to_owned());
        self
    }

    /// Declares a content field from a whole schema entry, as an authored definition does.
    pub fn field_schema(mut self, schema: FieldSchema) -> Self {
        self.0.field_schema(schema);
        self
    }

    /// Makes this vertex a container with its own boundary and output.
    pub fn container(mut self, answers: impl crate::traits::Container) -> Self {
        self.0.container = Some(Arc::new(answers));
        self
    }

    /// Makes this a selection, answered by a type that implements [`Selection`].
    pub fn selection(mut self, answers: impl Selection) -> Self {
        self.0.selection = Some(Arc::new(answers));
        self
    }

    /// Declares an action kind an element emits as a member of a composition.
    pub fn emits(mut self, action: &str) -> Self {
        if !self.0.description.emits.iter().any(|known| known == action) {
            self.0.description.emits.push(action.to_owned());
        }
        self
    }

    /// Declares an action kind an element accepts as a member of a composition.
    pub fn accepts(mut self, action: &str) -> Self {
        if !self.0.description.accepts.iter().any(|known| known == action) {
            self.0.description.accepts.push(action.to_owned());
        }
        self
    }

    /// Declares an action kind an element times as a member of a composition.
    pub fn times(mut self, action: &str) -> Self {
        if !self.0.description.times.iter().any(|known| known == action) {
            self.0.description.times.push(action.to_owned());
        }
        self
    }

    /// Lets an element carry content fields the kind does not declare.
    pub fn open(mut self) -> Self {
        self.0.description.open = true;
        self
    }

    /// Limits an element to the content fields the kind declares.
    pub fn closed(mut self) -> Self {
        self.0.description.open = false;
        self
    }
}

// what every building block that joins endpoints can answer
macro_rules! connector {
    ($builder:ident) => {
        impl $builder {
            /// Answers [`Connector`] for this kind with a type that implements it.
            pub fn connector(mut self, answers: impl Connector) -> Self {
                self.0.connector = Some(Arc::new(answers));
                self
            }
        }
    };
}
connector!(EdgeBuilder);
connector!(SplitBuilder);
connector!(JoinBuilder);

impl EdgeBuilder {
    /// Declares a field of an action kind. One the base declared is replaced.
    pub fn field(mut self, name: &str, ty: FieldType) -> Self {
        self.0.field(name, ty);
        self
    }

    /// Declares a field of an action kind from a whole schema entry, as an authored definition does.
    pub fn field_schema(mut self, schema: FieldSchema) -> Self {
        self.0.field_schema(schema);
        self
    }

    /// Permits only directed edges of this kind.
    pub fn directed(mut self) -> Self {
        self.0.description.direction = Some(Directions::Directed);
        self
    }

    /// Permits only undirected edges of this kind.
    pub fn undirected(mut self) -> Self {
        self.0.description.direction = Some(Directions::Undirected);
        self
    }

    /// Permits directed and undirected edges of this kind.
    pub fn either(mut self) -> Self {
        self.0.description.direction = Some(Directions::Either);
        self
    }

    /// Makes this an edge of the control flow graph, answered by a type that implements [`Control`].
    pub fn control(mut self, answers: impl Control) -> Self {
        self.0.control = Some(Arc::new(answers));
        self
    }

    /// Makes this an edge of the data flow graph, answered by a type that implements [`Data`].
    pub fn data(mut self, answers: impl Data) -> Self {
        self.0.data = Some(Arc::new(answers));
        self
    }

    /// Makes this an edge of the call graph, answered by a type that implements [`Call`].
    pub fn call(mut self, answers: impl Call) -> Self {
        self.0.call = Some(Arc::new(answers));
        self
    }

    /// Cancels pending work when the edge is traversed.
    pub fn cancel(mut self, answers: impl crate::traits::Cancel) -> Self {
        self.0.cancel = Some(Arc::new(answers));
        self
    }

    /// Makes this an edge of the control flow graph that says what traversing it does.
    pub fn traverse(self, traverse: impl Fn(&Site<'_>) -> Traversal + Send + Sync + 'static) -> Self {
        self.control(Traverses(traverse))
    }

    /// Makes this an edge of the data flow graph that says what it carries and where to.
    pub fn carry(self, carry: impl Fn(&Site<'_>) -> Carry + Send + Sync + 'static) -> Self {
        self.data(Carries(carry))
    }

    /// Makes this an edge of the call graph that says which end runs inside the other.
    pub fn nest(self, nest: impl Fn(&Site<'_>) -> Nesting + Send + Sync + 'static) -> Self {
        self.call(Nests(nest))
    }
}

// one method written as a closure, standing in for a type that implements the trait
macro_rules! closure {
    ($name:ident, $text:literal) => {
        struct $name<F>(F);

        impl<F> std::fmt::Debug for $name<F> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str($text)
            }
        }

        impl<F: Send + Sync + 'static> Element for $name<F> {}
        impl<F: Send + Sync + 'static> Connector for $name<F> {}
    };
}
closure!(Traverses, "traverse");
closure!(Nests, "nest");
closure!(Carries, "carry");

impl<F> Data for Carries<F>
where
    F: Fn(&Site<'_>) -> Carry + Send + Sync + 'static,
{
    fn carry(&self, site: &Site<'_>) -> Carry {
        (self.0)(site)
    }
}

impl<F> Control for Traverses<F>
where
    F: Fn(&Site<'_>) -> Traversal + Send + Sync + 'static,
{
    fn traverse(&self, site: &Site<'_>) -> Traversal {
        (self.0)(site)
    }
}

impl<F> Call for Nests<F>
where
    F: Fn(&Site<'_>) -> Nesting + Send + Sync + 'static,
{
    fn nest(&self, site: &Site<'_>) -> Nesting {
        (self.0)(site)
    }
}

impl SplitBuilder {
    /// Sets the split behavior for this kind.
    pub fn split(mut self, answers: impl Split) -> Self {
        self.0.split = Some(Arc::new(answers));
        self
    }

    /// Says which branches a split of this kind takes.
    pub fn route(mut self, route: impl Fn(&Site<'_>) -> Routing + Send + Sync + 'static) -> Self {
        self.0.routes.route = Some(Arc::new(route));
        self.0.split = Some(Arc::new(self.0.routes.clone()));
        self
    }

    /// Says how many times a split of this kind takes its branches, when that is more than once.
    pub fn instances(mut self, instances: impl Fn(&Site<'_>) -> Option<Instancing> + Send + Sync + 'static) -> Self {
        self.0.routes.instances = Some(Arc::new(instances));
        self.0.split = Some(Arc::new(self.0.routes.clone()));
        self
    }
}

impl JoinBuilder {
    /// Sets the join behavior for this kind.
    pub fn join(mut self, answers: impl Join) -> Self {
        self.0.join = Some(Arc::new(answers));
        self
    }

    /// Says when a join of this kind has seen enough of its inputs to go on.
    pub fn enabled(mut self, enabled: impl Fn(&Site<'_>) -> Enabled + Send + Sync + 'static) -> Self {
        self.0.routes.enabled = Some(Arc::new(enabled));
        self.0.join = Some(Arc::new(self.0.routes.clone()));
        self
    }
}

/// How an edge kind has its source ask for its target, in the words of the provider that declares it.
///
/// A kind states this with [`describes`](EdgeBuilder::describes). The language then writes the
/// request into the source and the answer into whatever reads the exchange, so both are
/// ordinary values of the graph: the source's output names each target it asks for, the target
/// is given what was asked, and a later step reads the whole exchange by one name.
#[derive(Clone, Copy, Debug)]
pub struct Asking {
    /// The name a step reads the exchange by, as in `source.thread`.
    pub told: &'static str,
    /// The field of the source that opens the exchange and of a later step that continues it.
    pub opens: &'static str,
    /// The field of the source that holds its requests.
    pub gives: &'static str,
    /// The field of the target that holds what it is asked with and the one that holds what it answers.
    pub takes: (&'static str, &'static str),
    /// The field of the target that says what went wrong, when a target may fail.
    pub fails: Option<&'static str>,
    /// Why the kinds of a source and a target do not fit, when they do not.
    pub fits: fn(&crate::KindDef, &crate::KindDef) -> Option<&'static str>,
    /// Whether a step of a kind that follows a target and states no opening continues the exchange.
    pub continues: fn(&crate::KindDef) -> bool,
    /// What names one request, as a value drawn when the source runs.
    pub id: fn(crate::SrcRange) -> crate::ast::Expr,
    /// One request as the source's output holds it.
    pub request: fn(&Asked) -> crate::ast::Expr,
    /// The source's output, from what the author wrote there and the requests as items of a list.
    pub output: fn(Option<crate::ast::Expr>, Vec<crate::ast::Expr>, crate::SrcRange) -> crate::ast::Expr,
    /// What a target answered, as a later reader is told it.
    pub answer: fn(&Asked) -> crate::ast::Expr,
    /// Where a source lists what it may ask for, when it does.
    pub lists: Option<Listing>,
}

/// Where a step that asks lists the targets it may ask for.
///
/// The source and every step that carries its exchange on hold the list under `key` of `field`.
#[derive(Clone, Copy, Debug)]
pub struct Listing {
    /// The field of the step that holds the list.
    pub field: &'static str,
    /// The key of the list in that field.
    pub key: &'static str,
    /// One target as the list holds it.
    pub entry: fn(&Offered) -> crate::ast::Expr,
}

/// What a request can be asked with: each name, its type when one is declared, and whether it is required.
pub type Parameters = Vec<(String, Option<&'static str>, bool)>;

/// One target a step may ask for, as the step lists it.
#[derive(Clone, Debug)]
pub struct Offered {
    /// A reference to the target.
    pub target: crate::ast::Expr,
    /// The properties the target states.
    pub stated: Vec<String>,
    /// What the target is asked with: each name, its type where one is known, and whether it is always given.
    pub parameters: Parameters,
    /// Where the request is written.
    pub range: crate::SrcRange,
}

impl Offered {
    /// A read of a path under the target, as in `target.props.name`.
    pub fn of_target(&self, keys: &[&str]) -> crate::ast::Expr {
        let mut read = self.target.clone();
        if let crate::ast::ExprKind::Ref { path } = &mut read.kind {
            path.extend(keys.iter().map(|key| (*key).to_owned()));
        }
        read
    }
}

/// How a step is answered by a vertex that keeps what it holds through a run.
///
/// A vertex kind states this with [`describes`](VertexBuilder::describes). A step of the kind names
/// the keeper it calls and the action it calls with. Each edge of the keeper's graphs that accepts
/// the action may guard on what the keeper holds, change it, and say what the step is answered.
/// The language writes those offers onto the step, and the environment picks one where the step
/// is arrived at and tells the step its answer.
#[derive(Clone, Copy, Debug)]
pub struct Serving {
    /// The property of the step that names the keeper.
    pub of: &'static str,
    /// The property of the step that names the action it calls with.
    pub action: &'static str,
    /// The field of the step that holds what it is asked with.
    pub takes: &'static str,
    /// The fields of the step that hold what it answers and what went wrong.
    pub gives: (&'static str, &'static str),
    /// The field of the step the offers are kept in, and their key there.
    pub keeps: (&'static str, &'static str),
    /// The context key the step reads its answer by.
    pub told: &'static str,
    /// The entry of an edge that says what the step is answered.
    pub reply: &'static str,
    /// The entry of an edge that says what went wrong.
    pub error: &'static str,
    /// The entry of an edge, the property of the keeper and the field of the step that say how long an answer takes.
    pub lasts: &'static str,
}

/// One request, in references a provider builds its values from.
#[derive(Clone, Debug)]
pub struct Asked {
    /// A read of the name of the request.
    pub id: crate::ast::Expr,
    /// A reference to the target.
    pub target: crate::ast::Expr,
    /// A read of what the target is asked with, or of what it answered.
    pub value: crate::ast::Expr,
    /// A read of what went wrong at the target, when the target says what can.
    pub failed: Option<crate::ast::Expr>,
    /// Where the request is written.
    pub range: crate::SrcRange,
}

impl Asked {
    /// A read of a path under the target, as in `target.props.name`.
    pub fn of_target(&self, keys: &[&str]) -> crate::ast::Expr {
        let mut read = self.target.clone();
        if let crate::ast::ExprKind::Ref { path } = &mut read.kind {
            path.extend(keys.iter().map(|key| (*key).to_owned()));
        }
        read
    }
}
