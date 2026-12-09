//! Parse and validate bts source independently of its consumers.
//!
//! Use [`syntax::parse`] to inspect source structure without checking its meaning.
//! Use [`semantics::compile`] to resolve references and check the language's semantic rules.
//! Compilation produces a [`Model`] for consumers to evaluate, generate from, or
//! inspect. [`walking`] lays a model out as a plan and runs the plan, asking an
//! environment the consumer supplies for whatever the model does not say. This crate
//! contacts no external service.
//!
//! A provider extends the language with its own kinds and functions and says which
//! kinds and context keys it gives meaning to. It declares them in a [`ProviderSchema`].
//! [`semantics::compile_module_with_provider`] compiles source against one, and
//! [`Model::unsupported`] reports what the provider gives no meaning to.
#![warn(missing_docs)]

mod ast;
mod diag;
mod expr;
pub mod ext;
mod lexing;
mod model;
mod modeling;
mod parsing;
pub mod spec;
pub mod walking;

pub use diag::{Diag, DiagPhase, Diags, SrcRange};
pub use model::*;
pub use modeling::{Check, kinds};

/// Semantic validation and resolved models for language consumers.
///
/// Compilation parses source, checks language rules, and resolves references.
/// Runtime-dependent expressions remain in the model for consumers to evaluate.
/// Use [`crate::syntax`] when only source structure is needed.
pub mod semantics {
    use crate::{Diag, DiagPhase, Diags, Model, SrcRange, lexing::lex, modeling::model, parsing::parse};

    /// A named source supplied by the caller without filesystem or package loading.
    #[derive(Debug, Clone, Copy)]
    pub struct Source<'a> {
        /// A display name for diagnostics and model provenance.
        pub name: &'a str,
        /// Source text in the ordinary language syntax.
        pub text: &'a str,
    }

    /// Parses source, resolves references, and checks the language's semantic rules.
    ///
    /// Lexing or parsing errors are returned without validating. Validation reports
    /// every independent mistake in the module once, each at its own location, and
    /// skips checks that depend on an element that already failed. Identical
    /// diagnostics are reported once. Empty source is rejected.
    /// Runtime-dependent values are retained as expressions for consumers to evaluate.
    /// Successful compilation does not guarantee that every runtime evaluation succeeds.
    /// Modifying the returned model can invalidate its references and type guarantees.
    ///
    pub fn compile(src: &str) -> Result<Model, Diags> {
        compile_module(src, false)
    }

    /// Compiles source with an explicit policy for empty modules.
    ///
    /// With `allow_empty = true`, a module containing no declarations returns an
    /// empty model. All nonempty source receives the same checks as [`compile`].
    /// This supports consumers that interpret an empty module as removing resources.
    pub fn compile_module(src: &str, allow_empty: bool) -> Result<Model, Diags> {
        compile_module_with_definitions(
            Source {
                name: "<source>",
                text: src,
            },
            &[],
            allow_empty,
        )
    }

    /// Compiles user source together with caller-supplied kind definitions.
    ///
    /// Definition sources may contain only definitions. All kinds and traits share one
    /// namespace and resolve together, including forward references across sources.
    /// Duplicate names are errors, including identical declarations.
    /// Source ranges use local byte offsets and a source index. Index zero identifies
    /// `source`, and index `n + 1` identifies `definitions[n]`. Successful models
    /// retain the corresponding names in [`Model::sources`]. The caller retains
    /// source text and can use these indexes to render diagnostics with [`Diag::render`].
    pub fn compile_with_definitions(source: Source<'_>, definitions: &[Source<'_>]) -> Result<Model, Diags> {
        compile_module_with_definitions(source, definitions, false)
    }

    /// Compiles user source together with the definitions a provider declares.
    ///
    /// Source indexes follow [`compile_with_definitions`], and
    /// [`ProviderSchema::definition`](crate::ProviderSchema::definition) returns the
    /// definition source an index refers to. Calls to the provider's functions are
    /// checked against their descriptors and stay in the model as
    /// [`Func::Call`](crate::Func::Call). This does not check what the provider
    /// supports. Use [`Model::unsupported`] with the elements the provider walks.
    pub fn compile_module_with_provider(
        source: Source<'_>,
        provider: &crate::ProviderSchema<'_>,
        allow_empty: bool,
    ) -> Result<Model, Diags> {
        compile_files(&[source], provider, allow_empty)
    }

    /// Compiles all user files with the providers the module declares, and no others.
    ///
    /// A module declares a provider with a statement such as `(agent:provider);`, and
    /// gets the providers that one stands on as well. The kinds and functions of a
    /// provider the module does not declare are unknown to it. A module that declares
    /// none is checked against the language alone.
    pub fn compile_declared(
        files: &[Source<'_>],
        provider: &crate::ProviderSchema<'_>,
        allow_empty: bool,
    ) -> Result<Model, Diags> {
        compile_joined(files, provider, allow_empty, true)
    }

    /// Compiles all user files in one namespace, followed by provider sources.
    /// A diagnostic's source index selects its file and its offsets are local to that file.
    pub fn compile_files(
        files: &[Source<'_>],
        provider: &crate::ProviderSchema<'_>,
        allow_empty: bool,
    ) -> Result<Model, Diags> {
        compile_joined(files, provider, allow_empty, false)
    }

    fn compile_joined(
        files: &[Source<'_>],
        provider: &crate::ProviderSchema<'_>,
        allow_empty: bool,
        declared: bool,
    ) -> Result<Model, Diags> {
        let whole = [crate::JoinedProvider {
            id: provider.id,
            definitions: provider.definitions.len(),
            kinds: provider.kinds.len(),
            functions: provider.functions.len(),
            requires: provider.requires,
        }];
        let owners = if provider.joined.is_empty() {
            &whole[..]
        } else {
            provider.joined
        };
        compile_sources(
            files,
            provider.definitions,
            provider.functions,
            provider.kinds,
            owners,
            allow_empty,
            declared,
        )
    }

    /// Compiles with supplied definitions and an explicit empty user module policy.
    ///
    /// Provider declarations do not make an empty user module nonempty. When empty
    /// user source is allowed, supplied kinds are still validated and retained.
    pub fn compile_module_with_definitions(
        source: Source<'_>,
        definitions: &[Source<'_>],
        allow_empty: bool,
    ) -> Result<Model, Diags> {
        compile_sources(&[source], definitions, &[], &[], &[], allow_empty, false)
    }

    fn compile_sources(
        files: &[Source<'_>],
        definitions: &[Source<'_>],
        functions: &[crate::FunctionDesc],
        kinds: &[fn() -> crate::KindDef],
        owners: &[crate::JoinedProvider<'_>],
        allow_empty: bool,
        declared: bool,
    ) -> Result<Model, Diags> {
        fn document(source: Source<'_>, index: usize) -> Result<crate::ast::GraphDocument, Diags> {
            let mut tokens = tracing::info_span!("lex")
                .in_scope(|| lex(source.text))
                .map_err(|mut errors| {
                    for error in &mut errors {
                        error.r#where.source = index;
                    }
                    errors
                })?;
            for token in &mut tokens {
                token.range.source = index;
            }
            tracing::info_span!("parse").in_scope(|| parse(tokens, source.text))
        }

        let mut ast = crate::ast::GraphDocument {
            rules: Vec::new(),
            paths: Vec::new(),
            definitions: Vec::new(),
        };
        let mut errors = Diags::new();
        for (index, &file) in files.iter().enumerate() {
            match document(file, index) {
                Ok(parsed) => {
                    ast.rules.extend(parsed.rules);
                    ast.paths.extend(parsed.paths);
                    ast.definitions.extend(parsed.definitions);
                }
                Err(more) => errors.extend(more),
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        let empty = ast.rules.is_empty() && ast.paths.is_empty() && ast.definitions.is_empty();
        // a provider declaration is a statement about the module, and leaves no vertex
        let mut providers: Vec<&str> = Vec::new();
        ast.paths.retain(|path| {
            let crate::ast::GraphOrigin::Vertex(crate::ast::GraphVertex::Declaration(vertex)) = &path.start else {
                return true;
            };
            if vertex.header.kind != "provider" || !path.steps.is_empty() {
                return true;
            }
            let header = &vertex.header;
            let report = |what: String, range| Diag {
                when: DiagPhase::Validation,
                what,
                r#where: range,
            };
            let bare = header.indices.is_empty()
                && header.props.is_none()
                && vertex.body.is_none()
                && vertex.vertices.is_empty()
                && vertex.paths.is_empty()
                && vertex.members.is_empty();
            match header
                .name
                .as_deref()
                .and_then(|name| owners.iter().find(|owner| owner.id == name))
            {
                _ if !bare => errors.push(report(
                    "a provider declaration is a name and the kind alone, as in `(agent:provider);`".to_owned(),
                    header.range,
                )),
                Some(owner) if providers.contains(&owner.id) => {}
                Some(owner) => providers.push(owner.id),
                // a caller compiling for the providers it has is not choosing among them
                None if !declared && header.name.is_some() => {}
                None => {
                    let known: Vec<_> = owners.iter().map(|owner| format!("`{}`", owner.id)).collect();
                    let known = match known.split_last() {
                        None => "no provider is available here".to_owned(),
                        Some((last, [])) => format!("the provider here is {last}"),
                        Some((last, rest)) => format!("the providers here are {} and {last}", rest.join(", ")),
                    };
                    errors.push(match &header.name {
                        Some(name) => report(
                            format!("unknown provider `{name}`, {known}"),
                            header.name_range.unwrap_or(header.range),
                        ),
                        None => report(format!("a provider declaration names its provider, {known}"), header.range),
                    });
                }
            }
            false
        });
        if !errors.is_empty() {
            return Err(errors);
        }
        // a declared provider brings the ones it stands on
        let mut next = 0;
        while let Some(&id) = providers.get(next) {
            for required in owners.iter().filter(|owner| owner.id == id).flat_map(|owner| owner.requires) {
                if let Some(owner) = owners.iter().find(|owner| owner.id == *required)
                    && !providers.contains(&owner.id)
                {
                    providers.push(owner.id);
                }
            }
            next += 1;
        }
        let scoped = |owner: &crate::JoinedProvider<'_>| !declared || providers.contains(&owner.id);
        // what each provider out of scope would have defined, so a use of it can say which to declare
        let mut hidden = std::collections::HashMap::new();
        let (mut functions_kept, mut kinds_kept, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        let (mut function, mut kind) = (0, 0);
        let mut owner_of_definition = Vec::new();
        for owner in owners {
            let in_scope = scoped(owner);
            for described in functions.iter().skip(function).take(owner.functions) {
                if in_scope {
                    functions_kept.push(*described);
                } else {
                    hidden.insert(described.doc.name.to_owned(), owner.id);
                }
            }
            let mut built = 0;
            for make in kinds.iter().skip(kind).take(owner.kinds) {
                if in_scope {
                    kinds_kept.push(*make);
                    built += 1;
                } else {
                    hidden.insert(make().name().to_owned(), owner.id);
                }
            }
            owner_of_definition.extend(std::iter::repeat_n((owner.id, in_scope), owner.definitions));
            kept.push((owner.id, owner.definitions, built));
            function += owner.functions;
            kind += owner.kinds;
        }
        let (functions, kinds, owners) = (&functions_kept[..], &kinds_kept[..], &kept[..]);
        let mut supplied_definitions = Vec::new();
        for (index, definition) in definitions.iter().enumerate() {
            let supplied = document(*definition, index + files.len())?;
            if let Some((id, false)) = owner_of_definition.get(index) {
                for definition in supplied.definitions {
                    if let Some(name) = definition.head.header.name {
                        hidden.insert(name, id);
                    }
                }
                continue;
            }
            if let Some(range) = supplied
                .paths
                .first()
                .map(|p| p.range)
                .or_else(|| supplied.rules.first().map(|r| r.range))
            {
                return Err(vec![Diag {
                    when: DiagPhase::Validation,
                    what: "definition sources may contain only definitions".to_owned(),
                    r#where: range,
                }]);
            }
            supplied_definitions.extend(supplied.definitions);
        }
        if empty && !allow_empty {
            return Err(vec![Diag {
                when: DiagPhase::Validation,
                what: "expected at least one graph statement".to_owned(),
                r#where: SrcRange::new(0, 0),
            }]);
        }
        supplied_definitions.append(&mut ast.definitions);
        ast.definitions = supplied_definitions;
        let built = qualify(&mut ast, files.len(), kinds, owners, &hidden)?;
        let mut compiled = if ast.rules.is_empty() && ast.paths.is_empty() && ast.definitions.is_empty() && kinds.is_empty() {
            Model::default()
        } else {
            tracing::info_span!("model")
                .in_scope(|| model(ast, functions, kinds, &built, files.len(), definitions.len()))
                .map_err(|mut errors| {
                    // a call to a function of a provider out of scope says which provider to declare
                    for error in &mut errors {
                        let called = error
                            .what
                            .strip_prefix("unknown function `")
                            .and_then(|rest| rest.split('`').next());
                        if let Some((name, id)) = called.and_then(|name| hidden.get_key_value(name)) {
                            error.what = undeclared(name, "function", id);
                        }
                    }
                    errors
                })?
        };
        compiled.providers = providers.iter().map(|id| (*id).to_owned()).collect();
        compiled.user_sources = files.len();
        compiled.sources = files
            .iter()
            .copied()
            .chain(definitions.iter().copied())
            .chain(crate::model::expression_sources(kinds))
            .map(|source| source.name.to_owned())
            .collect();
        Ok(compiled)
    }

    // what a use of something from a provider the module does not declare is told
    fn undeclared(name: &str, what: &str, provider: &str) -> String {
        format!(
            "`{name}` is a {what} of the provider `{provider}`, which the module does not declare, add `({provider}:provider);`"
        )
    }

    /// Settles whose kind each kind name means, before anything is resolved.
    ///
    /// A bare name is the author's kind when the author defines one, and a provider's
    /// otherwise. A provider's own definitions mean the provider's kinds. `world.sentence`
    /// is the kind `sentence` of the provider `world` wherever it is written. A provider's
    /// kind keeps its bare name unless the author or another provider defines the same
    /// name, and then it is known by its qualified name alone. Returns the name each
    /// built kind and each built kind it names goes by, for those that changed.
    fn qualify(
        ast: &mut crate::ast::GraphDocument,
        user_count: usize,
        kinds: &[fn() -> crate::KindDef],
        owners: &[(&str, usize, usize)],
        hidden: &std::collections::HashMap<String, &str>,
    ) -> Result<Vec<std::collections::HashMap<String, String>>, Diags> {
        use crate::ast::*;
        use std::collections::{HashMap, HashSet};

        // the sources and built kinds of each provider, and the names it defines
        let mut names: Vec<HashSet<String>> = vec![HashSet::new(); owners.len()];
        let mut owner_of_source = HashMap::new();
        let mut owner_of_kind = Vec::new();
        let (mut source, mut kind) = (user_count, 0);
        for (index, (_, sources, built)) in owners.iter().enumerate() {
            for _ in 0..*sources {
                owner_of_source.insert(source, index);
                source += 1;
            }
            for _ in 0..*built {
                if let Some(built) = kinds.get(kind) {
                    names[index].insert(built().name().to_owned());
                }
                owner_of_kind.push(index);
                kind += 1;
            }
        }
        let mut user = HashSet::new();
        for definition in &ast.definitions {
            let Some(name) = definition.head.header.name.clone() else {
                continue;
            };
            match owner_of_source.get(&definition.range.source) {
                Some(owner) => drop(names[*owner].insert(name)),
                None => drop(user.insert(name)),
            }
        }
        let holders = |name: &str| (0..owners.len()).filter(|owner| names[*owner].contains(name)).count();
        let shadowed = |owner: usize, name: &str| names[owner].contains(name) && (user.contains(name) || holders(name) > 1);
        let known = |owner: usize, name: &str| {
            if shadowed(owner, name) {
                format!("{}.{name}", owners[owner].0)
            } else {
                name.to_owned()
            }
        };
        // the name a kind goes by, read from where it is written
        let settle = |scope: Option<usize>, written: &str, range: SrcRange| -> Result<String, Diag> {
            let missing =
                |name: &str| (hidden.get(name)).filter(|_| scope.is_none() && !user.contains(name) && holders(name) == 0);
            let bare = written.split_once('.').map_or(written, |(_, name)| name);
            if let Some(provider) =
                missing(bare).filter(|provider| bare == written || written.starts_with(&format!("{provider}.")))
            {
                return Err(Diag {
                    when: DiagPhase::Validation,
                    what: undeclared(bare, "kind", provider),
                    r#where: range,
                });
            }
            if let Some((provider, name)) = written.split_once('.') {
                return Ok(match owners.iter().position(|owner| owner.0 == provider) {
                    Some(owner) if names[owner].contains(name) => known(owner, name),
                    _ => written.to_owned(),
                });
            }
            if let Some(owner) = scope.filter(|owner| names[*owner].contains(written)) {
                return Ok(known(owner, written));
            }
            if user.contains(written) || holders(written) < 2 {
                return Ok(written.to_owned());
            }
            if scope.is_some() {
                return Ok(written.to_owned());
            }
            let among: Vec<_> = (0..owners.len())
                .filter(|owner| names[*owner].contains(written))
                .map(|owner| format!("`{}.{written}`", owners[owner].0))
                .collect();
            Err(Diag {
                when: DiagPhase::Validation,
                what: format!(
                    "`{written}` is a kind of more than one provider, write {}",
                    among.join(" or ")
                ),
                r#where: range,
            })
        };

        // where a name is written and the name it goes by, or why it has none
        type Settle<'a> = &'a dyn Fn(Option<usize>, &str, SrcRange) -> Result<String, Diag>;
        struct Pass<'a> {
            settle: Settle<'a>,
            scope: Option<usize>,
            errors: Diags,
        }
        impl Pass<'_> {
            fn name(&mut self, kind: &mut String, range: SrcRange) {
                match (self.settle)(self.scope, kind, range) {
                    Ok(settled) => *kind = settled,
                    Err(error) => self.errors.push(error),
                }
            }
            fn header(&mut self, header: &mut GraphHeader) {
                self.name(&mut header.kind, header.kind_range);
            }
            // a reference in a definition names a kind
            fn reference(&mut self, expr: &mut Expr) {
                let range = expr.range;
                let named = match &mut expr.kind {
                    ExprKind::GraphRef { target, .. } => &mut target.kind,
                    other => other,
                };
                if let ExprKind::Ref { path } = named
                    && path.len() <= 2
                {
                    let mut written = path.join(".");
                    self.name(&mut written, range);
                    if written != path.join(".") {
                        *path = vec![written];
                    }
                }
            }
            fn vertex(&mut self, vertex: &mut GraphVertex, definition: bool) {
                match vertex {
                    GraphVertex::Declaration(declaration) => self.declaration(declaration),
                    GraphVertex::Reference(expr) if definition => self.reference(expr),
                    GraphVertex::Reference(_) | GraphVertex::Iteration(..) | GraphVertex::Boundary => {}
                }
            }
            fn declaration(&mut self, declaration: &mut GraphVertexDecl) {
                self.header(&mut declaration.header);
                self.inside(declaration);
            }
            fn inside(&mut self, declaration: &mut GraphVertexDecl) {
                declaration.vertices.iter_mut().for_each(|vertex| self.vertex(vertex, false));
                declaration.paths.iter_mut().for_each(|path| self.path(path));
            }
            fn path(&mut self, path: &mut GraphPath) {
                match &mut path.start {
                    GraphOrigin::Vertex(vertex) => self.vertex(vertex, false),
                    GraphOrigin::Selector(_) => {}
                    GraphOrigin::Join(join) => self.join(join),
                }
                self.steps(&mut path.steps, false);
            }
            fn steps(&mut self, steps: &mut [GraphStep], definition: bool) {
                for step in steps {
                    match step {
                        GraphStep::Edge(edge) => self.edge(edge, definition),
                        GraphStep::Split(split) => self.split(split),
                        GraphStep::Arms(arms) => arms.iter_mut().for_each(|arm| self.steps(arm, definition)),
                    }
                }
            }
            fn edge(&mut self, edge: &mut GraphEdgeStep, definition: bool) {
                // the edge of a definition is a relationship, which is a word of the language
                if !definition {
                    edge.edges.iter_mut().for_each(|header| self.header(header));
                    (edge.series.iter_mut())
                        .flat_map(|(headers, _)| headers)
                        .for_each(|header| self.header(header));
                }
                self.vertex(&mut edge.target, definition);
            }
            fn split(&mut self, split: &mut GraphSplit) {
                self.header(&mut split.header);
                split.entries.iter_mut().for_each(|entry| self.edge(entry, false));
                split.continuations.iter_mut().for_each(|path| self.path(path));
            }
            fn join(&mut self, join: &mut GraphJoin) {
                // an old join kind is told its new name, whatever a provider calls a vertex
                if crate::modeling::renamed_kind(crate::Construct::Join, &join.kind).is_none() {
                    self.name(&mut join.kind, join.kind_range);
                }
                for input in &mut join.inputs {
                    if let GraphJoinInput::Arc { source, edges } = input {
                        self.vertex(source, false);
                        edges.iter_mut().for_each(|header| self.header(header));
                    }
                }
                match &mut join.target {
                    GraphJoinTarget::Endpoint(vertex) => self.vertex(vertex, false),
                    GraphJoinTarget::Branches(split) => self.split(split),
                }
                if let Some((headers, _)) = &mut join.delivery {
                    headers.iter_mut().for_each(|header| self.header(header));
                }
            }
            fn pattern(&mut self, pattern: &mut GraphPattern) {
                fn vertex(pass: &mut Pass<'_>, matched: &mut GraphPatternVertex) {
                    match matched {
                        GraphPatternVertex::Set(members, _) => members.iter_mut().for_each(|member| vertex(pass, member)),
                        GraphPatternVertex::Constraint(constraint) => pass.name(&mut constraint.kind, constraint.kind_range),
                        GraphPatternVertex::Reference(_) => {}
                    }
                }
                for path in &mut pattern.paths {
                    if let Some(start) = &mut path.start {
                        vertex(self, start);
                    }
                    for part in &mut path.parts {
                        match part {
                            PatternPart::Group(group) => self.pattern(group),
                            PatternPart::Step(step) => {
                                for edge in &mut step.edges {
                                    self.name(&mut edge.kind, edge.kind_range);
                                }
                                vertex(self, &mut step.target);
                            }
                        }
                    }
                }
            }
        }

        let mut pass = Pass {
            settle: &settle,
            scope: None,
            errors: Diags::new(),
        };
        for definition in &mut ast.definitions {
            pass.scope = owner_of_source.get(&definition.range.source).copied();
            // the head of a definition names what it defines, and its kind is a construct
            if let (Some(owner), Some(name)) = (pass.scope, definition.head.header.name.as_mut()) {
                *name = known(owner, name);
            }
            pass.inside(&mut definition.head);
            pass.steps(&mut definition.steps, true);
        }
        pass.scope = None;
        ast.paths.iter_mut().for_each(|path| pass.path(path));
        for rule in &mut ast.rules {
            pass.pattern(&mut rule.pattern);
            if let RuleAction::Add(path) = &mut rule.action {
                pass.path(path);
            }
        }
        if !pass.errors.is_empty() {
            return Err(pass.errors);
        }
        // a built kind names itself and its base, and each of those may go by another name now
        Ok((kinds.iter().zip(&owner_of_kind))
            .map(|(built, owner)| {
                let built = built();
                let mut changed = HashMap::new();
                for name in std::iter::once(built.name()).chain(built.base().as_ref().map(|base| base.name())) {
                    if let Ok(settled) = settle(Some(*owner), name, SrcRange::new(0, 0))
                        && settled != name
                    {
                        changed.insert(name.to_owned(), settled);
                    }
                }
                changed
            })
            .collect())
    }
}

/// Source structure before reference resolution and semantic validation.
///
/// Parsing checks structure without checking names, types, or allowed fields.
/// Use [`crate::semantics::compile`] to lower and validate the graph.
pub mod syntax {
    use crate::{Diag, DiagPhase, Diags, ast};

    pub use crate::ast::GraphDocument as Ast;
    pub use crate::ast::{Attr, BinOp, Expr, ExprKind, ObjectItem, Port, PortDirection, PortSource, TemplatePart, UnaryOp};
    pub use crate::ast::{
        Definition, GraphDocument, GraphEdgeStep, GraphHeader, GraphJoin, GraphJoinInput, GraphJoinTarget, GraphOrigin,
        GraphPath, GraphReferenceKind, GraphSplit, GraphStep, GraphVertex, GraphVertexDecl, IndexBinding, Removal, RewriteRule,
        RuleAction,
    };
    pub use crate::ast::{
        GraphPattern, GraphPatternConstraint, GraphPatternStep, GraphPatternVertex, PatternCount, PatternKind, PatternPart,
        PatternPath,
    };

    /// Parses a source graph without checking its meaning.
    ///
    /// Vertices, connections, splits and joins retain their authored structure.
    /// Indentation attaches selectors and joins to splits. Names, kinds and
    /// target membership and pattern matches are resolved later.
    pub fn parse(source: &str) -> Result<Ast, crate::Diags> {
        let tokens = crate::lexing::lex(source)?;
        crate::parsing::parse(tokens, source)
    }

    /// Parses one expression and requires all input to belong to that expression.
    ///
    /// Names and types are not checked. Consumers can apply their own expression
    /// rules, as generation filters do. Invalid syntax returns source diagnostics.
    pub fn parse_expression(source: &str) -> Result<Expr, crate::Diags> {
        let tokens = crate::lexing::lex(source)?;
        crate::parsing::parse_expression(tokens, source)
    }

    /// Parses dotted names and quoted bracket names into path segments.
    ///
    /// This checks path syntax only. It does not look up names in a model or decide
    /// which resources a consumer may select. Numeric indexes and other expressions
    /// are rejected. Diagnostics refer to byte positions in `src`.
    ///
    /// ```
    /// assert_eq!(bts_lang::syntax::parse_traversal(r#"trace["run"].task.answer"#)?,
    ///            ["trace", "run", "task", "answer"]);
    /// # Ok::<(), bts_lang::Diags>(())
    /// ```
    pub fn parse_traversal(src: &str) -> Result<Vec<String>, Diags> {
        fn segments(expr: ast::Expr) -> Result<Vec<String>, Diags> {
            let range = expr.range;
            match expr.kind {
                ast::ExprKind::Ref { path } => Ok(path),
                ast::ExprKind::Index { target, index } if matches!(index.kind, ast::ExprKind::Str(_)) => {
                    let mut path = segments(*target)?;
                    let ast::ExprKind::Str(name) = index.kind else {
                        unreachable!()
                    };
                    path.push(name);
                    Ok(path)
                }
                _ => Err(vec![Diag {
                    when: DiagPhase::Parsing,
                    what: "expected a traversal with dotted or quoted bracket segments".to_owned(),
                    r#where: range,
                }]),
            }
        }
        segments(parse_expression(src)?)
    }
}
