//! What a provider is, and the workflows a provider can support.
//!
//! [`Contributor`] is what every provider does: it declares its kinds, its functions
//! and what it gives meaning to in a [`bts_lang::ProviderSchema`], supplies what runs
//! each function, and supplies authoring guidance. [`Provider`] is a contributor that
//! also says which elements of a model it walks and lowers a model for its consumers.
//! [`With`] puts a provider and a contributor together, so a shape can use the kinds
//! and functions of both. A contributor may walk elements of its own, and what it
//! makes of them reaches the provider as [`Supplied`] values. [`On`] builds one
//! provider on another: the one beneath lowers a model, and the one above adds what
//! is its own to it and delivers. [`conformance::check`] verifies that an
//! implementer is consistent.
//!
//! [`DataProvider`] and [`CodeProvider`] are the delivery side. Providers implement
//! only the workflows they support. Applications supply configuration and choose
//! their providers in one place, and reach them through these traits everywhere else.

pub mod agent;
pub mod braintrust;
pub mod conformance;
pub mod world;

use crate::mocking::{Function, code, data};
use bts_lang::semantics::Source;
use bts_lang::{Diag, DiagPhase, Diags, ElementId, Model, ProviderSchema, Value, VertexId};
use std::any::TypeId;
use std::sync::Mutex;

/// Identifies a provider whose supported workflows are declared through capability traits.
pub trait Bundle {
    const ID: &'static str;
}

/// Authoring guidance a provider contributes to a generated skill.
///
/// Each section is Markdown that starts at a second-level heading. A section a
/// provider has nothing to say in is empty.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Guidance {
    /// How to author source for this provider, from the request to a finished shape.
    pub workflow: &'static str,
    /// How the provider presents what a shape produces.
    pub presentation: &'static str,
    /// Notes on the provider's kinds, shown above its definitions.
    pub definitions: &'static str,
}

impl Guidance {
    /// The sections in the order a skill shows them.
    pub fn sections(&self) -> [&'static str; 3] {
        [self.workflow, self.presentation, self.definitions]
    }
}

/// One contributor's share of what a host compiles and documents.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// What the contributor declares.
    pub schema: ProviderSchema<'static>,
    /// What the contributor tells authors.
    pub guidance: Guidance,
}

/// What a contributor makes of the elements it walks, for the provider that lowers the model.
///
/// The values are written in the language's own model, so the provider lowers them
/// the way it lowers anything an author wrote.
#[derive(Clone, Debug, Default)]
pub struct Supplied {
    /// The elements the contributor walks. The provider reads their fields and leaves the rest alone.
    pub elements: Vec<ElementId>,
    /// The value of a context key on a vertex the contributor walks.
    pub context: Vec<Supply>,
}

/// The value a contributor gives one context key on one vertex.
#[derive(Clone, Debug)]
pub struct Supply {
    /// The vertex that reads the key.
    pub vertex: VertexId,
    /// The key, read as `context.key`.
    pub key: String,
    /// What the key holds.
    pub value: Value,
}

impl Supplied {
    /// Whether a contributor walks a vertex.
    pub fn walks(&self, vertex: VertexId) -> bool {
        self.elements.contains(&ElementId::Vertex(vertex))
    }

    /// The value supplied for a context key on a vertex.
    pub fn value(&self, vertex: VertexId, key: &str) -> Option<&Value> {
        (self.context.iter())
            .find(|supply| supply.vertex == vertex && supply.key == key)
            .map(|supply| &supply.value)
    }

    fn extend(&mut self, other: Supplied) {
        self.elements.extend(other.elements);
        self.context.extend(other.context);
    }
}

/// Adds kinds, traits, context keys and functions to the language.
///
/// The schema is the declarative half and lives in the language crate. This trait
/// is the half that runs. A contributor that lowers nothing, such as one that only
/// supplies functions and the kinds built on them, implements this alone and joins
/// a [`Provider`] through [`With`].
pub trait Contributor: Bundle {
    /// The contributor's identity, definitions, functions and supported kinds and context keys.
    ///
    /// Its `id` equals [`Bundle::ID`].
    fn schema(&self) -> ProviderSchema<'static>;

    /// What runs each function the schema declares, one entry for each by name.
    fn functions(&self) -> &'static [Function] {
        &[]
    }

    /// The names of implementations the schema does not declare.
    ///
    /// Authors cannot call these. They appear only in values the contributor
    /// supplies, so each still runs everywhere a declared function would.
    fn internal(&self) -> &'static [&'static str] {
        &[]
    }

    /// Authoring guidance for the skill.
    fn guidance(&self) -> Guidance;

    /// The elements of a model the contributor walks.
    ///
    /// Only these are checked against its schema. Other elements may belong to
    /// another contributor and are left alone. A contributor that only adds
    /// definitions and functions walks nothing.
    fn elements(&self, _model: &Model) -> Vec<ElementId> {
        Vec::new()
    }

    /// What the contributor makes of the elements it walks.
    ///
    /// A failure is located at the graph element it concerns.
    fn supply(&self, _model: &Model) -> Result<Supplied, Diag> {
        Ok(Supplied::default())
    }

    /// The name of the contributor that walks an element, which for a pairing is the half that does.
    fn walker(&self, model: &Model, element: ElementId) -> Option<&'static str> {
        (self.elements(model).contains(&element)).then(|| self.schema().name)
    }

    /// Reports every walked element the contributor gives no meaning to.
    fn walked(&self, model: &Model) -> Diags {
        model.unsupported(&self.schema(), &self.elements(model))
    }

    /// The contributors this one is made of, in the order their definitions compile.
    fn parts(&self) -> Vec<Part> {
        vec![Part {
            schema: self.schema(),
            guidance: self.guidance(),
        }]
    }
}

/// Gives the language's kinds a meaning for consumers: the contract of a provider that lowers a model.
///
/// A host compiles source through [`Provider::compile_module`] and hands the lowered
/// model to the provider's consumers.
pub trait Provider: Contributor {
    /// What the provider's consumers run.
    type Lowered;

    /// Lowers a compiled model for the provider's consumers.
    ///
    /// The functions are every implementation in use, the provider's own and those
    /// of the contributors it is joined with, so a call in the model finds what runs
    /// it. A failure is located at the graph element it concerns when one is
    /// responsible.
    fn lower(&self, model: &Model, functions: &'static [Function]) -> Result<Self::Lowered, Diag>;

    /// Lowers a compiled model that reads what contributors supply.
    ///
    /// A provider that reads nothing from a contributor keeps this as it is. Such a
    /// provider rejects a read of an element it does not walk.
    fn lower_with(&self, model: &Model, functions: &'static [Function], _supplied: &Supplied) -> Result<Self::Lowered, Diag> {
        self.lower(model, functions)
    }

    /// Reports every walked element the provider gives no meaning to, and every
    /// function call the provider cannot accept, each at its own location.
    ///
    /// A call needs an implementation, and its arguments must pass the check the
    /// implementation supplies. Whether a consumer can run the function is that
    /// consumer's check, since only it knows what it generates. It asks
    /// [`Function::runs`] and reports the call at the same location.
    fn unsupported(&self, model: &Model) -> Diags {
        let mut diags = self.walked(model);
        let report = |range, what| Diag {
            when: DiagPhase::Validation,
            what,
            r#where: range,
        };
        for call in model.calls() {
            let name = call.function;
            let Some(function) = self.functions().iter().find(|function| function.name == name) else {
                diags.push(report(call.range, format!("function `{name}` has no implementation")));
                continue;
            };
            if let Some(Err(what)) = function.check.map(|check| check(call.args)) {
                diags.push(report(call.range, format!("function `{name}` {what}")));
            }
        }
        diags
    }

    /// Compiles source with the provider's definitions and lowers it.
    fn compile(&self, source: &str) -> Result<Self::Lowered, String> {
        self.compile_module(source, false).map_err(|errors| format!("{errors:?}"))
    }

    /// Compiles source while preserving diagnostics and the empty module policy.
    ///
    /// Everything the provider does not support is reported together.
    fn compile_module(&self, source: &str, allow_empty: bool) -> Result<Self::Lowered, Diags> {
        self.compile_files(
            &[Source {
                name: "input.bt",
                text: source,
            }],
            allow_empty,
        )
    }

    /// Resolves a module against all registered kind schemas and function descriptors.
    fn validate_files(&self, files: &[Source<'_>], allow_empty: bool) -> Result<Model, Diags> {
        bts_lang::semantics::compile_files(files, &self.schema(), allow_empty)
    }

    /// Resolves a module against the providers it declares, and no others.
    ///
    /// A host that offers several providers compiles an author's module this way. A
    /// module declares a provider with a statement such as `(agent:provider);`.
    fn validate_declared(&self, files: &[Source<'_>], allow_empty: bool) -> Result<Model, Diags> {
        bts_lang::semantics::compile_declared(files, &self.schema(), allow_empty)
    }

    /// Compiles and lowers the files of one module with the providers it declares.
    fn compile_declared(&self, files: &[Source<'_>], allow_empty: bool) -> Result<Self::Lowered, Diags> {
        let model = self.validate_declared(files, allow_empty)?;
        self.prepare(&model)
    }

    /// Checks the files of one module against the providers it declares: that they
    /// are valid, and that what they declare lowers.
    fn check_declared(&self, files: &[Source<'_>]) -> Result<(), Diags> {
        let model = self.validate_declared(files, false)?;
        if self.lowers(&model) {
            self.prepare(&model)?;
        }
        Ok(())
    }

    /// Compiles and lowers the files of one module together.
    fn compile_files(&self, files: &[Source<'_>], allow_empty: bool) -> Result<Self::Lowered, Diags> {
        let model = self.validate_files(files, allow_empty)?;
        self.prepare(&model)
    }

    /// Checks consumer capabilities and constructs the values a consumer needs.
    fn prepare(&self, model: &Model) -> Result<Self::Lowered, Diags> {
        let unsupported = self.unsupported(model);
        if !unsupported.is_empty() {
            return Err(unsupported);
        }
        self.lower(model, self.functions()).map_err(|diag| vec![diag])
    }

    /// Whether the model declares anything this provider lowers.
    ///
    /// A module of graphs alone is valid source with nothing for a consumer to run.
    fn lowers(&self, _model: &Model) -> bool {
        true
    }

    /// Checks the files of one module: that they are valid, and that what they declare lowers.
    fn check_files(&self, files: &[Source<'_>]) -> Result<(), Diags> {
        let model = self.validate_files(files, false)?;
        if self.lowers(&model) {
            self.prepare(&model)?;
        }
        Ok(())
    }
}

/// A provider joined by a contributor.
///
/// The provider lowers the model and delivers what it produces. The contributor adds
/// its definitions, functions and guidance, and supplies values for the elements it
/// walks. Each checks its own elements against its own schema, and no element
/// belongs to both. Definitions compile in order, the provider's first. A function name has one definition among the two, which
/// [`conformance::check`] verifies. Joining another contributor to the result adds a
/// third, and so on.
#[derive(Clone, Copy, Debug, Default)]
pub struct With<P, C>(pub P, pub C);

// the joined schema and functions of each pairing, built once
struct Joined {
    schema: ProviderSchema<'static>,
    functions: &'static [Function],
    internal: &'static [&'static str],
}

// Joins the schemas and functions of two contributors once for each pairing. Definitions compile in
// the order given, and the pairing goes by the identity of `lead`.
// When the second stands on the first, a module that declares the second gets the first as well.
fn joined<T: 'static>(
    lead: ProviderSchema<'static>,
    first: &impl Contributor,
    second: &impl Contributor,
    stands: bool,
) -> &'static Joined {
    static JOINED: Mutex<Vec<(TypeId, &'static Joined)>> = Mutex::new(Vec::new());
    let id = TypeId::of::<T>();
    let known = |joined: &[(TypeId, &'static Joined)]| joined.iter().find(|(known, _)| *known == id).map(|(_, known)| *known);
    if let Some(known) = known(&JOINED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())) {
        return known;
    }
    // a side may be a pairing itself, which joins its own halves here, so nothing is asked of one while the list is held
    let (base, added) = (first.schema(), second.schema());
    let (functions, internal) = (
        both(first.functions(), second.functions()),
        both(first.internal(), second.internal()),
    );
    fn both<T: Clone>(first: &[T], second: &[T]) -> &'static [T] {
        Box::leak([first, second].concat().into_boxed_slice())
    }
    // each provider keeps its own name for its kinds, however many are joined
    fn parts(schema: &ProviderSchema<'static>) -> Vec<bts_lang::JoinedProvider<'static>> {
        if schema.joined.is_empty() {
            vec![bts_lang::JoinedProvider {
                id: schema.id,
                definitions: schema.definitions.len(),
                kinds: schema.kinds.len(),
                functions: schema.functions.len(),
                requires: &[],
            }]
        } else {
            schema.joined.to_vec()
        }
    }
    let beneath = parts(&base);
    let mut above = parts(&added);
    if stands {
        let ids: Vec<&'static str> = beneath.iter().map(|part| part.id).collect();
        for part in &mut above {
            part.requires = both(part.requires, &ids);
        }
    }
    let built: &'static Joined = Box::leak(Box::new(Joined {
        schema: ProviderSchema {
            definitions: both(base.definitions, added.definitions),
            vertices: both(base.vertices, added.vertices),
            edges: both(base.edges, added.edges),
            splits: both(base.splits, added.splits),
            joins: both(base.joins, added.joins),
            transitions: both(base.transitions, added.transitions),
            context: both(base.context, added.context),
            functions: both(base.functions, added.functions),
            kinds: both(base.kinds, added.kinds),
            joined: both(&beneath, &above),
            ..lead
        },
        functions,
        internal,
    }));
    let mut joined = JOINED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // another thread may have joined the same pairing meanwhile, and its result stands
    if let Some(known) = known(&joined) {
        return known;
    }
    joined.push((id, built));
    built
}

// Each side answers for its own elements, and an element both walk is reported once.
fn walked_together(first: &impl Contributor, second: &impl Contributor, model: &Model) -> Diags {
    let mut diags = first.walked(model);
    diags.extend(second.walked(model));
    let added = second.elements(model);
    for element in first.elements(model) {
        if !added.contains(&element) {
            continue;
        }
        let range = match element {
            ElementId::Vertex(id) => model.vertices[id.0].range,
            ElementId::Connection(id, _) | ElementId::Edge(id) => model.edges[id.0].range,
            ElementId::Split(id) => model.splits[id.0].range,
            ElementId::Join(id) => model.joins[id.0].range,
        };
        diags.push(Diag {
            when: DiagPhase::Validation,
            what: format!(
                "this belongs to {} and to {}, and an element belongs to one of them",
                first.walker(model, element).unwrap_or(first.schema().name),
                second.walker(model, element).unwrap_or(second.schema().name)
            ),
            r#where: range,
        });
    }
    diags.sort_by_key(|diag| (diag.r#where.source, diag.r#where.start));
    diags
}

impl<P: Provider + 'static, C: Contributor + 'static> With<P, C> {
    fn joined(&self) -> &'static Joined {
        joined::<Self>(self.0.schema(), &self.0, &self.1, false)
    }
}

impl<P: Bundle, C> Bundle for With<P, C> {
    const ID: &'static str = P::ID;
}

impl<P: Provider + 'static, C: Contributor + 'static> Contributor for With<P, C> {
    /// The provider's identity with the definitions and functions of both.
    fn schema(&self) -> ProviderSchema<'static> {
        self.joined().schema
    }

    fn functions(&self) -> &'static [Function] {
        self.joined().functions
    }

    fn internal(&self) -> &'static [&'static str] {
        self.joined().internal
    }

    fn guidance(&self) -> Guidance {
        self.0.guidance()
    }

    fn parts(&self) -> Vec<Part> {
        let mut parts = self.0.parts();
        parts.extend(self.1.parts());
        parts
    }

    fn elements(&self, model: &Model) -> Vec<ElementId> {
        let mut elements = self.0.elements(model);
        elements.extend(self.1.elements(model));
        elements
    }

    fn supply(&self, model: &Model) -> Result<Supplied, Diag> {
        let mut supplied = self.0.supply(model)?;
        supplied.extend(self.1.supply(model)?);
        Ok(supplied)
    }

    fn walker(&self, model: &Model, element: ElementId) -> Option<&'static str> {
        (self.0.walker(model, element)).or_else(|| self.1.walker(model, element))
    }

    fn walked(&self, model: &Model) -> Diags {
        walked_together(&self.0, &self.1, model)
    }
}

impl<P: Provider + 'static, C: Contributor + 'static> Provider for With<P, C> {
    type Lowered = P::Lowered;

    fn lower(&self, model: &Model, functions: &'static [Function]) -> Result<Self::Lowered, Diag> {
        self.lower_with(model, functions, &Supplied::default())
    }

    fn lower_with(&self, model: &Model, functions: &'static [Function], supplied: &Supplied) -> Result<Self::Lowered, Diag> {
        let mut supplied = supplied.clone();
        supplied.extend(self.1.supply(model)?);
        self.0.lower_with(model, functions, &supplied)
    }

    fn lowers(&self, model: &Model) -> bool {
        self.0.lowers(model)
    }
}

impl<P: DataProvider, C> DataProvider for With<P, C> {
    type Config = P::Config;
    type Client = P::Client;
    type ClientError = P::ClientError;
    type Format = P::Format;
    type Receipt = P::Receipt;
    type SendError = P::SendError;
    type Sink<'a>
        = P::Sink<'a>
    where
        Self: 'a,
        Self::Client: 'a;

    fn format(&self) -> Self::Format {
        self.0.format()
    }

    fn client(&self, config: &Self::Config) -> Result<Self::Client, Self::ClientError> {
        self.0.client(config)
    }

    fn sink<'a>(&'a self, client: &'a Self::Client) -> Self::Sink<'a> {
        self.0.sink(client)
    }
}

impl<P: CodeProvider, C> CodeProvider for With<P, C> {
    type CodeConfig = P::CodeConfig;
    type Emitter = P::Emitter;
    type Target = P::Target;

    fn emitter(&self) -> Self::Emitter {
        self.0.emitter()
    }

    fn code(&self, config: &Self::CodeConfig) -> Self::Target {
        self.0.code(config)
    }
}

/// Adds what is its own to the model another provider lowers.
///
/// A provider of resources that refer to agents implements this for the model the
/// agent provider lowers, and is put on it with [`On`].
pub trait Extends<L>: Contributor {
    /// Adds to the lowered model. A failure is located at the graph element it concerns.
    fn extend(&self, model: &Model, functions: &'static [Function], lowered: &mut L) -> Result<(), Diag>;

    /// Whether the model declares anything this adds.
    fn adds(&self, _model: &Model) -> bool {
        false
    }
}

/// A provider built on another.
///
/// The one beneath lowers the model. The one above adds what is its own to the
/// lowered model, and delivers what it produces. Definitions compile in order, those
/// beneath first, so the kinds above may extend them. The identity is that of the one
/// above.
#[derive(Clone, Copy, Debug, Default)]
pub struct On<E, B>(pub E, pub B);

impl<E: Extends<B::Lowered> + 'static, B: Provider + 'static> On<E, B> {
    fn joined(&self) -> &'static Joined {
        joined::<Self>(self.0.schema(), &self.1, &self.0, true)
    }
}

impl<E: Bundle, B> Bundle for On<E, B> {
    const ID: &'static str = E::ID;
}

impl<E: Extends<B::Lowered> + 'static, B: Provider + 'static> Contributor for On<E, B> {
    /// The identity of the one above with the definitions and functions of both.
    fn schema(&self) -> ProviderSchema<'static> {
        self.joined().schema
    }

    fn functions(&self) -> &'static [Function] {
        self.joined().functions
    }

    fn internal(&self) -> &'static [&'static str] {
        self.joined().internal
    }

    fn guidance(&self) -> Guidance {
        self.0.guidance()
    }

    fn parts(&self) -> Vec<Part> {
        let mut parts = self.1.parts();
        parts.extend(self.0.parts());
        parts
    }

    fn elements(&self, model: &Model) -> Vec<ElementId> {
        let mut elements = self.1.elements(model);
        elements.extend(self.0.elements(model));
        elements
    }

    fn supply(&self, model: &Model) -> Result<Supplied, Diag> {
        let mut supplied = self.1.supply(model)?;
        supplied.extend(self.0.supply(model)?);
        Ok(supplied)
    }

    fn walker(&self, model: &Model, element: ElementId) -> Option<&'static str> {
        (self.1.walker(model, element)).or_else(|| self.0.walker(model, element))
    }

    fn walked(&self, model: &Model) -> Diags {
        walked_together(&self.1, &self.0, model)
    }
}

impl<E: Extends<B::Lowered> + 'static, B: Provider + 'static> Provider for On<E, B> {
    type Lowered = B::Lowered;

    fn lower(&self, model: &Model, functions: &'static [Function]) -> Result<Self::Lowered, Diag> {
        self.lower_with(model, functions, &Supplied::default())
    }

    fn lower_with(&self, model: &Model, functions: &'static [Function], supplied: &Supplied) -> Result<Self::Lowered, Diag> {
        let mut lowered = self.1.lower_with(model, functions, supplied)?;
        self.0.extend(model, functions, &mut lowered)?;
        Ok(lowered)
    }

    fn lowers(&self, model: &Model) -> bool {
        self.1.lowers(model) || self.0.adds(model)
    }
}

impl<E: DataProvider, B> DataProvider for On<E, B> {
    type Config = E::Config;
    type Client = E::Client;
    type ClientError = E::ClientError;
    type Format = E::Format;
    type Receipt = E::Receipt;
    type SendError = E::SendError;
    type Sink<'a>
        = E::Sink<'a>
    where
        Self: 'a,
        Self::Client: 'a;

    fn format(&self) -> Self::Format {
        self.0.format()
    }

    fn client(&self, config: &Self::Config) -> Result<Self::Client, Self::ClientError> {
        self.0.client(config)
    }

    fn sink<'a>(&'a self, client: &'a Self::Client) -> Self::Sink<'a> {
        self.0.sink(client)
    }
}

impl<E: CodeProvider, B> CodeProvider for On<E, B> {
    type CodeConfig = E::CodeConfig;
    type Emitter = E::Emitter;
    type Target = E::Target;

    fn emitter(&self) -> Self::Emitter {
        self.0.emitter()
    }

    fn code(&self, config: &Self::CodeConfig) -> Self::Target {
        self.0.code(config)
    }
}

/// Supplies compatible formatting and delivery components for generated data.
///
/// The sink's input type must match the format's output. Client construction and
/// delivery errors retain their provider-specific types. Constructing a format
/// must not require credentials or contact a service, so previews can stay local.
pub trait DataProvider: Bundle {
    type Config;
    type Client;
    type ClientError: std::error::Error + 'static;
    type Format: data::Format;
    type Receipt;
    type SendError: std::error::Error + 'static;
    type Sink<'a>: data::Sink<Input = <Self::Format as data::Format>::Output, Receipt = Self::Receipt, Error = Self::SendError>
    where
        Self: 'a,
        Self::Client: 'a;

    /// Returns a format without loading configuration or creating a client.
    fn format(&self) -> Self::Format;

    /// Creates a shared client from application-supplied configuration.
    fn client(&self, config: &Self::Config) -> Result<Self::Client, Self::ClientError>;

    /// Binds delivery to the supplied client.
    fn sink<'a>(&'a self, client: &'a Self::Client) -> Self::Sink<'a>;
}

/// Supplies code emission and integration conventions for a generated codebase.
///
/// The target's slugs must satisfy the emitter's requirements. Returned exports
/// correspond to input items in order, and any target registrations must preserve
/// that association.
pub trait CodeProvider: Bundle {
    type CodeConfig;
    type Emitter: code::Emitter;
    type Target: code::Target;

    fn emitter(&self) -> Self::Emitter;

    /// Creates a target from application-supplied code generation settings without connecting to a service.
    fn code(&self, config: &Self::CodeConfig) -> Self::Target;
}
