//! Builds the model from the syntax tree: kinds, elements, bindings and the checks between them.
use crate::{
    Diag, DiagPhase, Diags, SrcRange, ast,
    expr::{self, ReferenceValue},
    model::*,
};
use ast::{ExprKind, GraphPattern, GraphPatternConstraint, GraphPatternStep, GraphPatternVertex, PatternPart, PatternPath};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

type Result<T> = std::result::Result<T, Diags>;

fn error(range: SrcRange, what: impl Into<String>) -> Diags {
    vec![Diag {
        when: DiagPhase::Validation,
        what: what.into(),
        r#where: range,
    }]
}

// Function calls stay in the model for the run, so an index bound works out the whole-number ones here.
fn index_integer(value: &Value) -> Option<i64> {
    match value {
        Value::Num(Number::Int(value)) => Some(*value),
        Value::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => index_integer(operand)?.checked_neg(),
        Value::Binary { op, lhs, rhs, .. } => {
            let (lhs, rhs) = (index_integer(lhs)?, index_integer(rhs)?);
            match op {
                BinOp::Add => lhs.checked_add(rhs),
                BinOp::Sub => lhs.checked_sub(rhs),
                BinOp::Mul => lhs.checked_mul(rhs),
                BinOp::Div => (lhs.checked_rem(rhs)? == 0).then(|| lhs.checked_div(rhs))?,
                BinOp::Rem => lhs.checked_rem(rhs),
                _ => None,
            }
        }
        Value::Func { func, .. } => match func {
            Func::Len { target } => match &**target {
                Value::Str(text) => i64::try_from(text.chars().count()).ok(),
                Value::Array(array) if array.elem.iter().all(|elem| matches!(elem, ArrayElem::Item(_))) => {
                    i64::try_from(array.elem.len()).ok()
                }
                _ => None,
            },
            Func::Min(values) => values
                .iter()
                .map(index_integer)
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .min(),
            Func::Max(values) => values
                .iter()
                .map(index_integer)
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .max(),
            Func::Abs { value } => index_integer(value)?.checked_abs(),
            Func::Clamp { value, min, max } => {
                let (value, min, max) = (index_integer(value)?, index_integer(min)?, index_integer(max)?);
                (min <= max).then(|| value.clamp(min, max))
            }
            _ => None,
        },
        _ => None,
    }
}

// keeps the diagnostics of both sides when either fails
fn both<A, B>(a: Result<A>, b: Result<B>) -> Result<(A, B)> {
    match (a, b) {
        (Ok(a), Ok(b)) => Ok((a, b)),
        (a, b) => Err(a.err().into_iter().chain(b.err()).flatten().collect()),
    }
}

// the first of each identical diagnostic, in reporting order
fn dedup(diags: Diags) -> Diags {
    let mut seen = HashSet::new();
    diags
        .into_iter()
        .filter(|diag| seen.insert((diag.what.clone(), diag.r#where.source, diag.r#where.start, diag.r#where.end)))
        .collect()
}

// resolution states shared by kinds, edges, splits and joins
const PENDING: u8 = 0;
const RESOLVING: u8 = 1;
const RESOLVED: u8 = 2;
// the failure was already reported, dependents fail with no diagnostics of their own
const FAILED: u8 = 3;

type IndexValues = Vec<(String, i64)>;
type FamilyKey = (Option<VertexId>, String);

struct Family {
    vertex: bool,
    dimensions: usize,
    members: BTreeMap<Vec<i64>, ElementId>,
}

impl Family {
    fn elements(&self, prefix: &[i64]) -> Vec<ElementId> {
        self.members
            .range(prefix.to_vec()..)
            .take_while(|(tuple, _)| tuple.starts_with(prefix))
            .map(|(_, id)| *id)
            .collect()
    }
}

fn indices(vertex: &ast::GraphVertex) -> &[ast::IndexBinding] {
    match vertex {
        ast::GraphVertex::Declaration(vertex) => &vertex.header.indices,
        ast::GraphVertex::Iteration(indices, _) => indices,
        _ => &[],
    }
}

#[derive(Clone)]
enum Anchor {
    Resolved(ElementId),
    MissingBoundary,
    Inline(ElementId),
    Join(JoinId),
    Vertex(VertexId),
    Reference(ast::Expr, Option<ElementId>, IndexValues),
}
// a field an element takes from its kind's value
#[derive(Clone)]
struct Computed {
    // the kind of the element
    kind: String,
    // the descriptor that states the value
    range: SrcRange,
    // the keys the kind supplies when the instance wrote an object over the value, none when it wrote nothing
    keys: Option<HashSet<String>>,
}

#[derive(Clone)]
struct RawEdge {
    source: Anchor,
    target: Anchor,
}
#[derive(Clone)]
struct RawSplit {
    source: Anchor,
}
#[derive(Clone)]
enum RawInput {
    Reference(ast::Expr),
    Arc(EdgeId),
}
#[derive(Clone)]
struct RawJoin {
    inputs: Vec<RawInput>,
    target: Anchor,
}
#[derive(Clone)]
struct RawPath {
    origin: RawOrigin,
    steps: Vec<PathStep>,
    range: SrcRange,
}
#[derive(Clone)]
enum RawOrigin {
    Vertex(Anchor),
    Selector(SplitId, Anchor),
    Join(JoinId),
}
// the first path segment of the binding that holds a supplied context value, which no author can write
const CONTEXT_VALUE: &str = "@context";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Slot {
    owner: ElementId,
    property: bool,
    path: Vec<String>,
}
#[derive(Clone)]
enum Cursor {
    Family(FamilyKey, Vec<i64>),
    Element(ElementId),
    Properties(ElementId),
    Slot(Slot),
    Value(ReferenceValue),
    Context(ElementId, Vec<String>),
}

struct Modeler {
    pattern_kinds: HashMap<(usize, usize), KindDef>,
    pattern_scopes: Vec<RuleBindings>,
    rule_scope: Option<RuleBindings>,
    rule_fields: HashMap<ElementId, Vec<RuleBindings>>,
    remaining_iterations: usize,
    graph_templates: HashMap<String, Rc<[ast::GraphPath]>>,
    expanding: Vec<String>,
    // graph definitions that some instance has expanded
    expanded: HashSet<String>,
    families: HashMap<FamilyKey, Family>,
    indices: IndexValues,
    element_indices: HashMap<ElementId, IndexValues>,
    model: Model,
    declarations: HashMap<(Option<VertexId>, String), SrcRange>,
    container: Option<VertexId>,
    inner_paths: Vec<(VertexId, RawPath)>,
    sets: BTreeMap<VertexId, Vec<Anchor>>,
    fields: HashMap<(ElementId, bool), Vec<ast::Attr>>,
    // the guard and the body of each edge that accepts a call in a graph a keeping vertex holds
    served: BTreeMap<EdgeId, (Option<ast::Expr>, Vec<ast::Attr>)>,
    memberships: Vec<(VertexId, Vec<ast::Expr>)>,
    raw_edges: Vec<RawEdge>,
    raw_splits: Vec<RawSplit>,
    raw_joins: Vec<RawJoin>,
    continuations: Vec<Vec<RawPath>>,
    edge_state: Vec<u8>,
    split_state: Vec<u8>,
    join_state: Vec<u8>,
    slots: HashMap<Slot, BindingId>,
    // bindings of fields that a rule made stale, by the field they belong to
    retired: HashMap<Slot, BindingId>,
    visiting: HashSet<Slot>,
    source_reads: HashSet<ElementId>,
    defaults: HashMap<Slot, Value>,
    // elements whose kind or properties could not be established, checks that read them are skipped
    unchecked: HashSet<ElementId>,
    // every name a definition statement introduced, including definitions that failed
    defined: HashSet<String>,
    // every context read with the element that owns it, the path after context and its location
    context_reads: Vec<(ElementId, Vec<String>, SrcRange)>,
    // the value expression of each provided context key and computed field, by the location of its descriptor
    values: HashMap<(usize, usize, usize), ast::Expr>,
    // the fields an element takes from its kind's value, with the kind that states it and where
    // a field merged with what the instance wrote also lists the keys the kind supplies
    computed: HashMap<(ElementId, String), Computed>,
    // the computed field being lowered, whose expression reads self and context only
    computing: Option<String>,
    // the same expressions for each element that supplies them, by element and key
    supplied: HashMap<(ElementId, String), ast::Expr>,
    // the functions a provider contributes to expressions
    functions: Rc<[FunctionDesc]>,
    errors: Diags,
}

impl Modeler {
    fn new(functions: &[FunctionDesc]) -> Self {
        Self {
            pattern_kinds: HashMap::new(),
            pattern_scopes: Vec::new(),
            rule_scope: None,
            rule_fields: HashMap::new(),
            remaining_iterations: 100_000,
            graph_templates: HashMap::new(),
            expanding: Vec::new(),
            expanded: HashSet::new(),
            families: HashMap::new(),
            indices: Vec::new(),
            element_indices: HashMap::new(),
            functions: functions.into(),
            model: Model::default(),
            declarations: HashMap::new(),
            container: None,
            inner_paths: Vec::new(),
            sets: BTreeMap::new(),
            fields: HashMap::new(),
            served: BTreeMap::new(),
            memberships: Vec::new(),
            raw_edges: Vec::new(),
            raw_splits: Vec::new(),
            raw_joins: Vec::new(),
            continuations: Vec::new(),
            edge_state: Vec::new(),
            split_state: Vec::new(),
            join_state: Vec::new(),
            slots: HashMap::new(),
            retired: HashMap::new(),
            visiting: HashSet::new(),
            source_reads: HashSet::new(),
            defaults: HashMap::new(),
            unchecked: HashSet::new(),
            defined: HashSet::new(),
            context_reads: Vec::new(),
            values: HashMap::new(),
            computed: HashMap::new(),
            computing: None,
            supplied: HashMap::new(),
            errors: Vec::new(),
        }
    }

    fn definitions(
        &mut self,
        definitions: &[ast::Definition],
        built: &[fn() -> KindDef],
        renamed: &[HashMap<String, String>],
        user_count: usize,
        source_count: usize,
    ) {
        let mut resolver = Definitions {
            built: built.iter().map(|kind| kind()).collect(),
            ..Default::default()
        };
        resolver.built_names = (resolver.built.iter().enumerate())
            .map(|(index, def)| {
                let changed = renamed.get(index).and_then(|changed| changed.get(def.name()));
                changed.map_or(def.name(), String::as_str).to_owned()
            })
            .collect();
        let sources = crate::model::expression_sources(built);
        let mut expressions = HashMap::new();
        for (index, source) in sources.iter().enumerate() {
            let source_id = source_count + index;
            let expression = crate::lexing::lex(source.text).and_then(|mut tokens| {
                for token in &mut tokens {
                    token.range.source = source_id;
                }
                crate::parsing::parse_expression(tokens, source.text)
            });
            match expression {
                Ok(expr) => {
                    let range = expr.range;
                    expressions.insert(source.text, range);
                    self.values.insert((range.source, range.start, range.end), expr);
                }
                Err(mut errors) => {
                    for error in &mut errors {
                        error.r#where.source = source_id;
                    }
                    self.errors.extend(errors);
                }
            }
        }
        for (index, def) in resolver.built.iter().enumerate() {
            let schema = def.description();
            // a built kind whose name the author or another provider also defines goes by its qualified name
            let known = |name: &str| {
                let changed = renamed.get(index).and_then(|changed| changed.get(name));
                changed.map_or(name, String::as_str).to_owned()
            };
            let name = &known(def.name());
            let name = name.as_str();
            // Source-backed providers can still attach behavior to a kind declared in their source.
            if definitions.iter().any(|declaration| {
                declaration.range.source >= user_count && declaration.head.header.name.as_deref() == Some(name)
            }) {
                continue;
            }
            let range = SrcRange::new(0, 0);
            if self.model.kind_names.contains_key(name) || builtin_construct(name).is_some() || reserved_name(name) {
                self.errors.extend(error(range, "duplicate kind or schema name"));
                continue;
            }
            let Some(base) = def.base() else {
                self.errors.extend(error(range, "a provider kind needs a base"));
                continue;
            };
            let mut fields = schema.fields.clone();
            let mut provides = schema.provides.clone();
            for ((context, key), text) in &def.parts().expressions {
                let entries = if *context { &mut provides } else { &mut fields };
                if let Some(field) = entries.iter_mut().find(|entry| entry.name == *key) {
                    field.value = expressions.get(text).copied();
                }
            }
            let id = KindId(self.model.kinds.len());
            self.model.kind_names.insert(name.to_owned(), id);
            self.defined.insert(name.to_owned());
            self.model.kinds.push(Kind {
                name: name.to_owned(),
                base: known(base.name()),
                base_kind: None,
                construct: schema.construct,

                direction: schema.direction,
                props: schema.properties.clone(),
                fields,
                open: schema.open,
                provides,
                requires: schema.requires.clone(),
                schemas: Vec::new(),
                def: def.clone(),
                range,
            });
        }
        for kind in &mut self.model.kinds {
            kind.base_kind = self.model.kind_names.get(&kind.base).copied();
            resolver
                .registered
                .insert(kind.name.clone(), (self.model.kind_names[&kind.name], kind.clone()));
        }
        for definition in definitions {
            if let Some(member) = definition.head.members.first() {
                self.errors
                    .extend(error(member.range, "a definition cannot select subgraph members"));
                continue;
            }
            let header = &definition.head.header;
            let defined = match construct_named(&header.kind) {
                Some(construct) => Defined::Kind(construct),
                None if matches!(header.kind.as_str(), "graph" | "subgraph") => Defined::Kind(Construct::Vertex),
                None if header.kind == "schema" => Defined::Schema,
                None => {
                    // the words older shapes wrote in a header
                    let hint = match header.kind.as_str() {
                        "node" => ", use vertex",
                        "fork" => ", use split",
                        "junction" => ", use join",
                        "trait" => ", use schema",
                        _ => "",
                    };
                    self.errors.extend(error(
                        header.range,
                        format!(
                            "a definition header names its construct: vertex, edge, split, join, transition, graph, subgraph or schema{hint}"
                        ),
                    ));
                    continue;
                }
            };
            // the parser admits only named heads
            let Some(name) = header.name.as_deref() else { continue };
            self.defined.insert(name.to_owned());
            let range = header.name_range.unwrap_or(header.range);
            let (relationships, shape_errors) = relationships(&definition.steps);
            let broken = !shape_errors.is_empty();
            self.errors.extend(shape_errors);
            let provided = (relationships.iter())
                .filter(|relationship| matches!(relationship.relation, Relation::Provides))
                .flat_map(|relationship| &relationship.keys);
            for descriptor in (provided.chain(definition.head.body.iter().flatten()))
                .flat_map(|key| schema_entries(&key.value).unwrap_or_default())
            {
                if descriptor.key == "value" {
                    self.values.insert(
                        (descriptor.range.source, descriptor.range.start, descriptor.range.end),
                        descriptor.value,
                    );
                }
            }
            if builtin_construct(name).is_some() || reserved_name(name) || name == "schema" {
                self.errors.extend(error(range, "definition name is reserved"));
            } else if resolver.names.contains_key(name) || resolver.registered.contains_key(name) {
                self.errors.extend(error(range, "duplicate kind or schema name"));
            } else {
                if header.kind == "graph" {
                    self.graph_templates
                        .insert(name.to_owned(), definition.head.paths.clone().into());
                }
                resolver.add(name, defined, &definition.head, relationships, definition.range, broken);
            }
        }
        for kind in &mut self.model.kinds {
            let attached = kind.def.parts().attached.clone();
            let range = kind.range;
            let mut origins = HashMap::new();
            match resolver.attach(kind, attached.iter().map(|name| (name.as_str(), range)), &mut origins) {
                Ok(()) => {
                    if !attached.is_empty() {
                        kind.def = define(kind, kind.def.clone(), [&[], &[], &[]]);
                    }
                    resolver.registered.get_mut(&kind.name).unwrap().1 = kind.clone();
                    resolver.registered_origins.insert(kind.name.clone(), origins);
                }
                Err(diags) => self.errors.extend(diags),
            }
        }
        for index in 0..resolver.entries.len() {
            let resolved = match resolver.entries[index].defined {
                Defined::Kind(construct) => resolver.resolve_kind(index, construct).map(drop),
                Defined::Schema => resolver.resolve_schema(index).map(drop),
            };
            if let Err(diags) = resolved {
                self.errors.extend(diags);
            }
            // a base resolves before what extends it, so each value is merged over one that is already whole
            for (stated, inherited) in std::mem::take(&mut resolver.over) {
                let at = |range: SrcRange| (range.source, range.start, range.end);
                let (Some(base), Some(written)) = (self.values.get(&at(inherited)), self.values.get(&at(stated))) else {
                    continue;
                };
                if let Some((items, _)) = merged(base, written) {
                    let mut value = written.clone();
                    value.kind = ast::ExprKind::Object(items);
                    self.values.insert(at(stated), value);
                }
            }
        }
        // an instance of a definition that failed to resolve is left unchecked rather than checked against a partial schema
        for (index, entry) in resolver.entries.iter().enumerate() {
            let name = entry.name.to_owned();
            match entry.defined {
                Defined::Kind(construct) => {
                    let id = KindId(self.model.kinds.len());
                    let kind = resolver.kinds[index].take();
                    if kind.is_some() {
                        self.model.kind_names.insert(name.clone(), id);
                    }
                    // a placeholder is only reachable with errors recorded, so the model holding it is never returned
                    self.model.kinds.push(kind.unwrap_or_else(|| Kind {
                        name,
                        base: construct.name().to_owned(),
                        base_kind: None,
                        construct,

                        direction: None,
                        props: Vec::new(),
                        fields: Vec::new(),
                        open: false,
                        provides: Vec::new(),
                        requires: Vec::new(),
                        schemas: Vec::new(),
                        def: kinds::root(construct),
                        range: entry.range,
                    }));
                }
                Defined::Schema => {
                    let id = SchemaId(self.model.schemas.len());
                    let resolved = resolver.schemas[index].take();
                    if resolved.is_some() {
                        self.model.schema_names.insert(name.clone(), id);
                    }
                    self.model.schemas.push(resolved.unwrap_or_else(|| Schema {
                        name,
                        base: None,
                        on: Vec::new(),
                        props: Vec::new(),
                        fields: Vec::new(),
                        provides: Vec::new(),
                        requires: Vec::new(),
                        range: entry.range,
                    }));
                }
            }
        }
        self.record_definitions(resolver.entries);
    }

    fn record_definitions(&mut self, entries: Vec<DefinitionEntry<'_>>) {
        let model = &mut self.model;
        let mut register = |name: &str, element| {
            let id = DefinitionId(model.definitions.len());
            model.definition_names.entry(name.to_owned()).or_default().push(id);
            model.definitions.push(element);
        };
        for (i, kind) in model.kinds.iter().enumerate() {
            register(&kind.name, DefinitionElement::Kind(KindId(i)));
        }
        for (i, schema) in model.schemas.iter().enumerate() {
            register(&schema.name, DefinitionElement::Schema(SchemaId(i)));
        }
        for kind in kinds::all() {
            register(kind.name(), DefinitionElement::Builtin(kind.clone()));
        }
        register("context", DefinitionElement::Context);
        for entry in entries {
            for relation in entry.relationships {
                let Some(targets) = model.definition_names.get(&relation.target) else {
                    continue;
                };
                let target = targets
                    .iter()
                    .find(|id| match (&model.definitions[id.0], entry.defined, relation.relation) {
                        (DefinitionElement::Builtin(base), Defined::Kind(construct), Relation::Extends) => {
                            base.description().construct == construct
                        }
                        _ => true,
                    });
                if let Some(&target) = target {
                    model.definitions.push(DefinitionElement::Relationship {
                        kind: relation.relation.name().into(),
                        source: model.definition_names[entry.name][0],
                        target,
                        range: relation.range,
                    });
                }
            }
        }
    }

    fn element_kind(&self, owner: ElementId) -> (&str, Construct) {
        match owner {
            ElementId::Vertex(id) => (&self.model.vertices[id.0].kind, Construct::Vertex),
            ElementId::Connection(_, _) => ("edge", Construct::Edge),
            ElementId::Edge(id) => (&self.model.edges[id.0].kind, Construct::Edge),
            ElementId::Split(id) => (&self.model.splits[id.0].kind, Construct::Split),
            ElementId::Join(id) => (&self.model.joins[id.0].kind, Construct::Join),
        }
    }

    fn kind_schema(&self, owner: ElementId) -> Option<&Kind> {
        let (name, _) = self.element_kind(owner);
        self.model.kind_names.get(name).map(|id| &self.model.kinds[id.0])
    }

    fn field_type(&self, slot: &Slot) -> FieldType {
        self.kind_schema(slot.owner)
            .and_then(|kind| {
                let fields = if slot.property { &kind.props } else { &kind.fields };
                fields.iter().find(|field| slot.path.len() == 1 && slot.path[0] == field.name)
            })
            .map(|field| field.ty)
            .or_else(|| {
                if !slot.property || slot.path.len() != 1 {
                    return None;
                }
                let (name, construct) = self.element_kind(slot.owner);
                let kind = kinds::named(construct, name).unwrap_or_else(|| kinds::root(construct));
                (kind.description().properties.iter())
                    .find(|field| field.name == slot.path[0])
                    .map(|field| field.ty)
            })
            .unwrap_or(FieldType::Any)
    }

    fn input_role(&self, owner: ElementId, property: bool, path: &[String]) -> bool {
        !property
            && self.kind_schema(owner).is_some_and(|kind| {
                kind.fields
                    .iter()
                    .any(|field| path.first() == Some(&field.name) && field.role.as_deref() == Some("input"))
            })
    }

    fn output_role(&self, owner: ElementId, property: bool, path: &[String]) -> bool {
        !property
            && path.len() == 1
            && self.kind_schema(owner).is_some_and(|kind| {
                kind.fields
                    .iter()
                    .any(|field| path.first() == Some(&field.name) && field.role.as_deref() == Some("output"))
            })
    }

    fn declare_family(&mut self, header: &ast::GraphHeader, vertex: bool) {
        if header.indices.is_empty() {
            return;
        }
        let name = header.name.as_ref().unwrap();
        let key = (self.container, name.clone());
        let range = header.name_range.unwrap();
        if let Some(reads) = reserved_for(name) {
            self.errors.extend(error(range, reserved_error(name, reads)));
        }
        if let Some(previous) = self.declarations.get(&key) {
            if *previous != range || !self.families.contains_key(&key) {
                self.errors.extend(error(range, format!("duplicate graph name `{name}`")));
                self.errors
                    .extend(error(*previous, format!("previous declaration of `{name}`")));
            }
        } else {
            self.declarations.insert(key.clone(), range);
            self.families.insert(
                key,
                Family {
                    vertex,
                    dimensions: header.indices.len(),
                    members: BTreeMap::new(),
                },
            );
        }
    }

    fn instance_name(&mut self, header: &ast::GraphHeader, id: ElementId) -> Option<String> {
        if header.indices.is_empty() {
            self.name(&header.name, id, header.name_range.unwrap_or(header.range));
            return header.name.clone();
        }
        self.name(&None, id, header.range);
        let base = header.name.as_ref()?;
        let family = self.families.get_mut(&(self.container, base.clone()))?;
        let mut name = base.clone();
        let mut tuple = Vec::new();
        for binding in &header.indices {
            let value = self
                .indices
                .iter()
                .rev()
                .find(|(variable, _)| variable == &binding.variable)?
                .1;
            name.push_str(&format!("[{value}]"));
            tuple.push(value);
        }
        if family.members.insert(tuple, id).is_some() {
            self.errors
                .extend(error(header.range, format!("duplicate family member `{name}`")));
        }
        Some(name)
    }

    fn each_index(&mut self, indices: &[&ast::IndexBinding], run: &mut impl FnMut(&mut Self)) {
        if indices.is_empty() {
            run(self);
            return;
        }
        let mut names = HashSet::new();
        for index in indices {
            if !names.insert(&index.variable) || self.indices.iter().any(|(name, _)| name == &index.variable) {
                self.errors.extend(error(index.range, "duplicate index variable"));
                return;
            }
        }
        self.expand_indices(indices, run);
    }

    // a later bound may read an earlier variable, so each dimension is evaluated as it is reached
    fn expand_indices(&mut self, indices: &[&ast::IndexBinding], run: &mut impl FnMut(&mut Self)) -> bool {
        let Some((index, rest)) = indices.split_first() else {
            run(self);
            return true;
        };
        let (Some(first), Some(last)) = (self.index_bound(&index.bounds.0), self.index_bound(&index.bounds.1)) else {
            return false;
        };
        let width =
            usize::try_from(i128::from(last) - i128::from(first) + 1).unwrap_or(if last < first { 0 } else { usize::MAX });
        // only the innermost dimension spends the budget, and an outer one must still fit in it
        let Some(remaining) = self.remaining_iterations.checked_sub(width) else {
            self.errors
                .extend(error(index.range, "a module can expand at most 100000 index iterations"));
            return false;
        };
        if rest.is_empty() {
            self.remaining_iterations = remaining;
        }
        for value in first..=last {
            self.indices.push((index.variable.clone(), value));
            let expanded = self.expand_indices(rest, run);
            self.indices.pop();
            if !expanded {
                return false;
            }
        }
        true
    }

    fn index_bound(&mut self, bound: &ast::Expr) -> Option<i64> {
        let variables = self.indices.clone();
        let lowered = expr::lower(bound.clone(), &self.functions.clone(), &mut |expr| {
            if let ExprKind::Ref { path } = &expr.kind
                && let [name] = path.as_slice()
                && let Some((_, value)) = variables.iter().rev().find(|(variable, _)| variable == name)
            {
                return Ok(expr::ReferenceValue {
                    value: Value::Num(Number::Int(*value)),
                    bindings: Vec::new(),
                });
            }
            Err(error(
                expr.range,
                "an index bound reads constants and earlier index variables",
            ))
        });
        match lowered.map(|value| index_integer(&value)) {
            Ok(Some(value)) => Some(value),
            Ok(None) => {
                self.errors
                    .extend(error(bound.range, "an index bound must be a constant integer"));
                None
            }
            Err(errors) => {
                self.errors.extend(errors);
                None
            }
        }
    }

    fn name(&mut self, name: &Option<String>, id: ElementId, range: SrcRange) {
        if !self.indices.is_empty() {
            self.element_indices.insert(id, self.indices.clone());
        }
        if let Some(container) = self.container {
            self.model.containers.insert(id, container);
            let members = &mut self.model.vertices[container.0].members;
            match id {
                ElementId::Vertex(id) => members.vertices.push(id),
                ElementId::Edge(id) => members.edges.push(id),
                _ => {}
            }
        }
        if let Some(name) = name {
            if let Some(reads) = reserved_for(name) {
                self.errors.extend(error(range, reserved_error(name, reads)));
                return;
            }
            let key = (self.container, name.clone());
            if let Some(previous) = self.declarations.get(&key) {
                self.errors.extend(error(range, format!("duplicate graph name `{name}`")));
                self.errors
                    .extend(error(*previous, format!("previous declaration of `{name}`")));
            } else {
                self.declarations.insert(key, range);
                if let Some(container) = self.container {
                    self.model.graphs.get_mut(&container).unwrap().names.insert(name.clone(), id);
                } else {
                    self.model.names.insert(name.clone(), id);
                }
            }
        }
    }

    // establishes that an instance names a built-in or declared kind of its own construct
    fn kind(&mut self, owner: ElementId, at: SrcRange) {
        let (name, construct) = self.element_kind(owner);
        let name = name.to_owned();
        self.kind_named(owner, &name, construct, at);
    }

    fn kind_named(&mut self, owner: ElementId, name: &str, construct: Construct, at: SrcRange) {
        let declared = self.model.kind_names.get(name).map(|id| self.model.kinds[id.0].construct);
        let message = if self.model.schema_names.contains_key(name) {
            format!("`{name}` is a schema, not a kind")
        } else if let Some(category) = declared.or_else(|| builtin_construct(name)) {
            if category == construct || kinds::named(construct, name).is_some() {
                return;
            }
            "kind does not belong to this graph construct".to_owned()
        } else if let Some(replacement) = renamed_kind(construct, name) {
            format!("unknown {} kind `{name}`, {replacement}", construct.name())
        } else if self.defined.contains(name) {
            // the definition already reported its own failure
            self.unchecked.insert(owner);
            return;
        } else {
            let built_in = kinds::all();
            let known = (built_in.iter())
                .filter(|kind| kind.description().construct == construct && kind.base().is_some())
                .map(|kind| kind.name())
                .chain([construct.name()])
                .chain(
                    self.model
                        .kinds
                        .iter()
                        .filter(|kind| kind.construct == construct)
                        .map(|kind| kind.name.as_str()),
                );
            format!("unknown {} kind `{name}`{}", construct.name(), suggestion(name, known))
        };
        self.errors.extend(error(at, message));
        self.unchecked.insert(owner);
    }

    fn fields(&mut self, owner: ElementId, property: bool, fields: &[ast::Attr]) {
        let mut fields = fields.to_vec();
        let (name, construct) = self.element_kind(owner);
        let name = name.to_owned();
        let schema = self.kind_schema(owner).cloned();
        // a name sits where its kind declares it, so a slipped space never changes what it means
        let elsewhere: Vec<String> = match &schema {
            Some(kind) => (if property { &kind.fields } else { &kind.props })
                .iter()
                .map(|entry| entry.name.clone())
                .collect(),
            None if property => Vec::new(),
            None => (kinds::named(construct, &name).into_iter())
                .flat_map(|kind| kind.description().properties.clone())
                .map(|entry| entry.name)
                .collect(),
        };
        fields.retain(|field| {
            if !elsewhere.contains(&field.key) {
                return true;
            }
            let key = &field.key;
            let message = if property {
                format!("`{key}` is a field of `{name}`, write it in the body, as in `{name} {{{key}: ...}}`")
            } else {
                format!("`{key}` is a property of `{name}`, write `{name}{{{key}: ...}}`")
            };
            self.errors.extend(error(key_range(field), message));
            self.unchecked.insert(owner);
            false
        });
        let action = matches!(owner, ElementId::Edge(_)) && self.model.kind_of(owner).derives(kinds::Action);
        if !property && !matches!(owner, ElementId::Vertex(_)) && !action {
            if let Some(field) = fields.first() {
                self.errors
                    .extend(error(key_range(field), "only a vertex and an action have body fields"));
                self.unchecked.insert(owner);
            }
            return;
        }
        if property && self.model.kind_of(owner).data().is_some() {
            fields.retain(|field| {
                if matches!(field.key.as_str(), "value" | "into") {
                    self.errors.extend(error(
                        key_range(field),
                        "declare the giving and receiving ports on vertex fields",
                    ));
                    return false;
                }
                true
            });
        }
        if property && self.model.kind_of(owner).selection().is_some() {
            fields.retain(|field| {
                if matches!(field.key.as_str(), "nodes" | "edges") {
                    self.errors.extend(error(
                        key_range(field),
                        "write subgraph members inside the parentheses after the properties",
                    ));
                    return false;
                }
                true
            });
        }
        // the root vertex kind takes any property, every other built-in has a fixed set
        if property && schema.is_none() && name != "vertex" && kinds::named(construct, &name).is_some() {
            let known = kinds::named(construct, &name)
                .map(|kind| kind.description().properties.clone())
                .unwrap_or_default();
            for field in &fields {
                if !known.iter().any(|entry| entry.name == field.key) {
                    let hint = match renamed_property(construct, &field.key) {
                        Some(replacement) => format!(", {replacement}"),
                        None => suggestion(&field.key, known.iter().map(|entry| entry.name.as_str())),
                    };
                    self.errors.extend(error(
                        key_range(field),
                        format!("unknown property `{}` for built-in kind `{name}`{hint}", field.key),
                    ));
                }
            }
        }
        if let Some(kind) = schema {
            let entries = if property { kind.props } else { kind.fields };
            if property || !kind.open {
                let what = if property { "property" } else { "field" };
                for field in &fields {
                    if !entries.iter().any(|entry| entry.name == field.key) {
                        let renamed = if property {
                            renamed_property(construct, &field.key)
                        } else {
                            removed_field(construct, &field.key)
                        };
                        let hint = match renamed {
                            Some(replacement) => format!(", {replacement}"),
                            None => suggestion(&field.key, entries.iter().map(|entry| entry.name.as_str())),
                        };
                        self.errors.extend(error(
                            key_range(field),
                            format!("unknown {what} `{}` for kind `{}`{hint}", field.key, kind.name),
                        ));
                    }
                }
            }
            for entry in entries {
                let computed = (entry.value).and_then(|at| self.values.get(&(at.source, at.start, at.end)).cloned());
                let stated = |keys| Computed {
                    kind: kind.name.clone(),
                    range: entry.range,
                    keys,
                };
                if let Some(written) = fields.iter_mut().find(|field| field.key == entry.name) {
                    // an object the instance writes is merged over the object its kind computes, key by key
                    if let Some((merged, keys)) = computed.and_then(|value| merged(&value, &written.value)) {
                        written.value.kind = ast::ExprKind::Object(merged);
                        self.computed.insert((owner, entry.name.clone()), stated(Some(keys)));
                    }
                } else {
                    if let Some(value) = computed {
                        // a computed field is lowered for each instance as if the instance had written it
                        self.computed.insert((owner, entry.name.clone()), stated(None));
                        fields.push(ast::Attr {
                            key: entry.name,
                            value,
                            range: entry.range,
                        });
                    } else if let Some(value) = entry.default {
                        self.defaults.insert(
                            Slot {
                                owner,
                                property,
                                path: vec![entry.name.clone()],
                            },
                            value,
                        );
                        fields.push(ast::Attr {
                            key: entry.name,
                            value: ast::Expr::new(ast::ExprKind::Null, entry.range),
                            range: entry.range,
                        });
                    } else if entry.required {
                        self.unchecked.insert(owner);
                        self.errors.extend(error(
                            self.element_range(owner),
                            format!(
                                "missing required {} `{}`",
                                if property { "property" } else { "field" },
                                entry.name
                            ),
                        ));
                    }
                }
            }
        }
        let mut seen = HashMap::new();
        for field in &fields {
            if let Some(previous) = seen.insert(field.key.clone(), field.range) {
                self.errors
                    .extend(error(field.range, format!("duplicate field `{}`", field.key)));
                self.errors.extend(error(previous, format!("previous field `{}`", field.key)));
            }
            if !property && field.key == "props" {
                self.errors
                    .extend(error(field.range, "`props` is reserved for graph element properties"));
            }
            if !property && field.key == "kind" {
                self.errors
                    .extend(error(field.range, "`kind` is reserved for the kind of a graph element"));
            }
        }
        self.fields.insert((owner, property), fields);
    }

    fn element_range(&self, owner: ElementId) -> SrcRange {
        match owner {
            ElementId::Vertex(id) => self.model.vertices[id.0].range,
            ElementId::Connection(id, _) | ElementId::Edge(id) => self.model.edges[id.0].range,
            ElementId::Split(id) => self.model.splits[id.0].range,
            ElementId::Join(id) => self.model.joins[id.0].range,
        }
    }

    fn vertex(&mut self, vertex: &ast::GraphVertex, owner: Option<ElementId>) -> Anchor {
        match vertex {
            ast::GraphVertex::Boundary => self.container.map(Anchor::Vertex).unwrap_or(Anchor::MissingBoundary),
            ast::GraphVertex::Reference(expr) | ast::GraphVertex::Iteration(_, expr) => Anchor::Reference(
                expr.clone(),
                owner.or(self.container.map(ElementId::Vertex)),
                self.indices.clone(),
            ),
            ast::GraphVertex::Declaration(vertex) => {
                let id = VertexId(self.model.vertices.len());
                let element = ElementId::Vertex(id);
                self.model.vertices.push(Vertex {
                    members: Members::default(),
                    name: vertex.header.name.clone(),

                    def: self.model.definition(Construct::Vertex, &vertex.header.kind),
                    kind: vertex.header.kind.clone(),
                    props: Vec::new(),
                    fields: Vec::new(),
                    range: vertex.range,
                });
                self.model.vertices[id.0].name = self.instance_name(&vertex.header, element);
                self.kind(element, vertex.header.kind_range);
                if !vertex.members.is_empty() {
                    self.memberships.push((id, vertex.members.clone()));
                }
                self.fields(element, true, vertex.header.props.as_deref().unwrap_or(&[]));
                self.fields(element, false, vertex.body.as_deref().unwrap_or(&[]));
                if vertex.header.kind == "set" {
                    let mut vertices = Vec::new();
                    for vertex in &vertex.vertices {
                        let bindings = self.vertex_indices(vertex).iter().collect::<Vec<_>>();
                        self.each_index(&bindings, &mut |this| vertices.push(this.vertex(vertex, Some(element))));
                    }
                    self.sets.insert(id, vertices);
                }
                if self.model.vertices[id.0].def.derives(kinds::Graph) {
                    self.model.graphs.insert(id, GraphBody::default());
                    let outer = self.container.replace(id);
                    let mut templates = Vec::new();
                    let mut kind = vertex.header.kind.as_str();
                    while let Some(kind_id) = self.model.kind_names.get(kind) {
                        if let Some(paths) = self.graph_templates.get(kind) {
                            templates.push((kind.to_owned(), paths.clone()));
                        }
                        kind = &self.model.kinds[kind_id.0].base;
                    }
                    for (name, paths) in templates.into_iter().rev() {
                        if self.expanding.contains(&name) {
                            self.errors.extend(error(
                                vertex.header.kind_range,
                                format!("recursive graph instance of `{name}`"),
                            ));
                            break;
                        }
                        self.expanded.insert(name.clone());
                        self.expanding.push(name);
                        // index variables in the calling statement are local to that statement
                        let outer_indices = std::mem::take(&mut self.indices);
                        self.graph_paths(id, &paths);
                        self.indices = outer_indices;
                        self.expanding.pop();
                    }
                    self.graph_paths(id, &vertex.paths);
                    self.container = outer;
                } else if !vertex.paths.is_empty() {
                    let what = format!("a `{}` holds no graphs, so nothing is declared inside it", vertex.header.kind);
                    self.errors.extend(error(vertex.range, what));
                }
                Anchor::Vertex(id)
            }
        }
    }

    fn graph_paths(&mut self, id: VertexId, paths: &[ast::GraphPath]) {
        for path in paths {
            let paths = self.paths(path, None);
            self.inner_paths.extend(paths.into_iter().map(|raw| (id, raw)));
        }
    }

    fn edge(&mut self, step: &ast::GraphEdgeStep, source: Anchor, split: Option<SplitId>) -> (Vec<EdgeId>, Anchor) {
        let target = self.vertex(&step.target, split.map(ElementId::Split));
        let (from, to) = if step.backward {
            (&target, &source)
        } else {
            (&source, &target)
        };
        let outer = self.connect(&step.edges, from.clone(), to.clone(), step.direction, split);
        let mut previous = outer.clone();
        for (headers, direction) in &step.series {
            let facets = self.connect(headers, from.clone(), to.clone(), *direction, split);
            let connection = ElementId::facets(&facets);
            for edge in previous {
                self.raw_edges[edge.0].target = Anchor::Inline(connection);
            }
            previous = facets;
        }
        (outer, target)
    }

    fn connect(
        &mut self,
        headers: &[ast::GraphHeader],
        source: Anchor,
        target: Anchor,
        direction: Direction,
        split: Option<SplitId>,
    ) -> Vec<EdgeId> {
        headers
            .iter()
            .map(|header| {
                let id = EdgeId(self.model.edges.len());
                let element = ElementId::Edge(id);
                self.model.edges.push(Edge {
                    wire: None,
                    name: header.name.clone(),

                    def: self.model.definition(Construct::Edge, &header.kind),
                    kind: header.kind.clone(),
                    source: VertexId(usize::MAX).into(),
                    target: VertexId(usize::MAX).into(),
                    props: Vec::new(),
                    fields: Vec::new(),
                    direction,
                    split,
                    range: header.range,
                });
                self.raw_edges.push(RawEdge {
                    source: source.clone(),
                    target: target.clone(),
                });
                self.edge_state.push(0);
                self.model.edges[id.0].name = self.instance_name(header, element);
                self.kind(element, header.kind_range);
                let props = header.props.as_deref().unwrap_or(&[]);
                let body = header.body.as_deref().map_or(&[][..], |body| body);
                if self.model.kind_of(element).derives(kinds::Action) && self.keeper(element).is_some() {
                    // what an edge of a keeper's graph says of a call is written onto the step that calls
                    let guard = props.iter().find(|attr| attr.key == "guard").map(|attr| attr.value.clone());
                    let rest: Vec<ast::Attr> = props.iter().filter(|attr| attr.key != "guard").cloned().collect();
                    self.fields(element, true, &rest);
                    self.served.insert(id, (guard, body.to_vec()));
                } else {
                    self.fields(element, true, props);
                    self.fields(element, false, body);
                }
                id
            })
            .collect()
    }

    fn join(&mut self, join: &ast::GraphJoin, split: Option<SplitId>) -> (JoinId, Anchor) {
        let mut kind = join.kind.clone();
        let mut props = join.props.clone().unwrap_or_default();
        let mut outputs = None;
        // the kind as a transition kind, when it is one
        let fires = match self.model.kind_names.get(&kind).map(|id| &self.model.kinds[id.0]) {
            Some(declared) if declared.construct == Construct::Transition => Some(declared.def.clone()),
            _ => kinds::named(Construct::Transition, &kind),
        };
        let target = match &join.target {
            ast::GraphJoinTarget::Endpoint(vertex) => {
                if fires.is_some() {
                    self.errors
                        .extend(error(join.kind_range, "a transition requires bracketed inputs and outputs"));
                }
                self.vertex(vertex, split.map(ElementId::Split))
            }
            ast::GraphJoinTarget::Branches(branches) => {
                if fires.is_none() && !self.defined.contains(&kind) {
                    self.errors
                        .extend(error(join.kind_range, "brackets on both sides require a transition kind"));
                }
                // each side takes the kind its property names, and the transition kind states the default
                let def = fires.clone().unwrap_or_else(|| kinds::root(Construct::Transition));
                let stated = |key: &str| {
                    let description = def.description();
                    let property = description.properties.iter().find(|property| property.name == key)?;
                    match &property.default {
                        Some(Value::Str(name)) => Some(name.clone()),
                        _ => None,
                    }
                };
                let mut output = (**branches).clone();
                kind = stated("join").unwrap_or_else(|| "synchronize".into());
                output.header.kind = stated("split").unwrap_or_else(|| "parallel".into());
                output.header.name = None;
                let mut seen = BTreeSet::new();
                props.retain(|attr| {
                    if !seen.insert(attr.key.clone()) {
                        self.errors
                            .extend(error(attr.range, format!("duplicate transition property `{}`", attr.key)));
                    }
                    let destination = match attr.key.as_str() {
                        "join" => &mut kind,
                        "split" => &mut output.header.kind,
                        _ => return true,
                    };
                    if let ast::ExprKind::Str(name) = &attr.value.kind {
                        *destination = name.clone();
                    } else {
                        self.errors
                            .extend(error(attr.range, "transition routing requires a constant kind name"));
                    }
                    false
                });
                let incoming = self.model.definition(Construct::Join, &kind);
                let declared = self.model.kind_names.get(&kind).map(|id| self.model.kinds[id.0].construct);
                if declared.map_or(kinds::named(Construct::Join, &kind).is_none(), |construct| {
                    construct != Construct::Join
                }) {
                    self.errors.extend(error(
                        join.kind_range,
                        format!("the `join` property of a transition names a join kind, and `{kind}` is not one"),
                    ));
                }
                let outgoing = self.model.definition(Construct::Split, &output.header.kind);
                let accepts = |kind: &KindDef, key: &str| kind.description().properties.iter().any(|p| p.name == key);
                output.header.props = Some(props.iter().filter(|p| accepts(&outgoing, &p.key)).cloned().collect());
                props.retain(|p| accepts(&incoming, &p.key) || !accepts(&outgoing, &p.key));
                outputs = Some(output);
                Anchor::Resolved(ElementId::Split(SplitId(self.model.splits.len())))
            }
        };
        let id = JoinId(self.model.joins.len());
        // the output side is made last, so its identity is filled in then
        let transition = outputs.is_some().then(|| {
            let transition = TransitionId(self.model.transitions.len());
            self.model.transitions.push(Transition {
                name: join.name.clone(),
                id: transition,
                def: fires.clone().unwrap_or_else(|| kinds::root(Construct::Transition)),
                kind: join.kind.clone(),
                join: id,
                split: SplitId(usize::MAX),
                range: join.range,
            });
            transition
        });
        self.raw_joins.push(RawJoin {
            inputs: Vec::new(),
            target: target.clone(),
        });
        self.join_state.push(0);
        self.model.joins.push(Join {
            name: join.name.clone(),
            id,
            def: self.model.definition(Construct::Join, &kind),
            kind,
            inputs: Vec::new(),
            props: Vec::new(),
            target: VertexId(usize::MAX).into(),
            split,
            transition,
            range: join.range,
        });
        self.name(&join.name, ElementId::Join(id), join.name_range.unwrap_or(join.range));
        if transition.is_some() {
            self.kind_named(ElementId::Join(id), &join.kind, Construct::Transition, join.kind_range);
        } else {
            self.kind(ElementId::Join(id), join.kind_range);
        }
        self.fields(ElementId::Join(id), true, &props);
        self.fields(ElementId::Join(id), false, join.body.as_deref().unwrap_or(&[]));
        if outputs.is_some() {
            // Keep the written header available through the named transition.
            let fields = self.fields.entry((ElementId::Join(id), true)).or_default();
            for attr in join.props.iter().flatten() {
                if !fields.iter().any(|field| field.key == attr.key) {
                    fields.push(attr.clone());
                }
            }
        }
        let mut inputs = Vec::new();
        for input in &join.inputs {
            match input {
                ast::GraphJoinInput::Reference(expr) => inputs.push(RawInput::Reference(expr.clone())),
                ast::GraphJoinInput::Arc { source, edges } => {
                    let mut bindings: Vec<_> = self.vertex_indices(source).iter().collect();
                    bindings.extend(self.header_indices(edges.iter()));
                    self.each_index(&bindings, &mut |this| {
                        let source = this.vertex(source, split.map(ElementId::Split));
                        inputs.extend(
                            this.connect(edges, source, Anchor::Join(id), Direction::Directed, None)
                                .into_iter()
                                .map(RawInput::Arc),
                        );
                    });
                }
            }
        }
        let target = if let (Some(output), Some(transition)) = (outputs, transition) {
            let output = self.split(&output, Anchor::Join(id));
            self.model.transitions[transition.0].split = output;
            Anchor::Resolved(ElementId::Split(output))
        } else {
            target
        };
        let delivery = match &join.delivery {
            Some((headers, direction)) => {
                let facets = self.connect(headers, Anchor::Join(id), target.clone(), *direction, None);
                Anchor::Inline(ElementId::facets(&facets))
            }
            None => target.clone(),
        };
        self.raw_joins[id.0] = RawJoin {
            inputs,
            target: delivery,
        };
        (id, target)
    }

    fn paths(&mut self, path: &ast::GraphPath, parent: Option<SplitId>) -> Vec<RawPath> {
        let mut result = Vec::new();
        let bindings = match &path.start {
            ast::GraphOrigin::Vertex(vertex) => self.vertex_indices(vertex).iter().collect(),
            ast::GraphOrigin::Join(join) => {
                let mut bindings = self.header_indices(join.delivery.iter().flat_map(|(headers, _)| headers));
                if let ast::GraphJoinTarget::Endpoint(vertex) = &join.target {
                    bindings.extend(self.vertex_indices(vertex));
                }
                bindings
            }
            _ => Vec::new(),
        };
        self.each_index(&bindings, &mut |this| result.push(this.path(path, parent)));
        result
    }

    fn path(&mut self, path: &ast::GraphPath, parent: Option<SplitId>) -> RawPath {
        let (origin, current) = match &path.start {
            ast::GraphOrigin::Vertex(vertex) => {
                let anchor = self.vertex(vertex, parent.map(ElementId::Split));
                (RawOrigin::Vertex(anchor.clone()), anchor)
            }
            ast::GraphOrigin::Selector(expr) => {
                let split = parent.expect("parser attaches selectors to splits");
                let anchor = Anchor::Reference(expr.clone(), Some(ElementId::Split(split)), self.indices.clone());
                (RawOrigin::Selector(split, anchor.clone()), anchor)
            }
            ast::GraphOrigin::Join(join) => {
                let (id, end) = self.join(join, parent);
                (RawOrigin::Join(id), end)
            }
        };
        let mut steps = Vec::new();
        if let (ast::GraphOrigin::Join(join), Anchor::Resolved(ElementId::Split(split))) = (&path.start, &current)
            && matches!(join.target, ast::GraphJoinTarget::Branches(_))
        {
            steps.push(PathStep::Split(*split));
        }
        steps.extend(self.steps(&path.steps, current));
        RawPath {
            origin,
            steps,
            range: path.range,
        }
    }

    fn vertex_indices<'a>(&mut self, vertex: &'a ast::GraphVertex) -> &'a [ast::IndexBinding] {
        if let ast::GraphVertex::Declaration(declaration) = vertex {
            self.declare_family(&declaration.header, true);
        }
        indices(vertex)
    }

    fn header_indices<'a>(&mut self, headers: impl Iterator<Item = &'a ast::GraphHeader>) -> Vec<&'a ast::IndexBinding> {
        let mut bindings = Vec::new();
        for header in headers {
            self.declare_family(header, false);
            bindings.extend(&header.indices);
        }
        bindings
    }

    fn edge_indices<'a>(&mut self, step: &'a ast::GraphEdgeStep) -> Vec<&'a ast::IndexBinding> {
        let headers = step.edges.iter().chain(step.series.iter().flat_map(|(headers, _)| headers));
        let mut bindings = self.header_indices(headers);
        bindings.extend(self.vertex_indices(&step.target));
        bindings
    }

    fn split(&mut self, split: &ast::GraphSplit, current: Anchor) -> SplitId {
        let id = SplitId(self.model.splits.len());
        let element = ElementId::Split(id);
        self.model.splits.push(Split {
            name: split.header.name.clone(),

            id,
            def: self.model.definition(Construct::Split, &split.header.kind),
            kind: split.header.kind.clone(),
            source: VertexId(usize::MAX).into(),
            props: Vec::new(),
            branches: Vec::new(),
            continuations: Vec::new(),
            range: split.range,
        });
        self.raw_splits.push(RawSplit { source: current.clone() });
        self.split_state.push(0);
        self.continuations.push(Vec::new());
        self.name(
            &split.header.name,
            element,
            split.header.name_range.unwrap_or(split.header.range),
        );
        self.kind(element, split.header.kind_range);
        self.fields(element, true, split.header.props.as_deref().unwrap_or(&[]));
        self.fields(element, false, split.header.body.as_deref().map_or(&[][..], |body| body));
        let mut branches = Vec::new();
        for entry in &split.entries {
            let bindings = self.edge_indices(entry);
            self.each_index(&bindings, &mut |this| {
                branches.push(this.edge(entry, current.clone(), Some(id)).0)
            });
        }
        self.model.splits[id.0].branches = branches;
        let paths = split
            .continuations
            .iter()
            .flat_map(|path| self.paths(path, Some(id)))
            .collect();
        self.continuations[id.0] = paths;
        id
    }

    fn steps(&mut self, authored: &[ast::GraphStep], mut current: Anchor) -> Vec<PathStep> {
        let mut steps = Vec::new();
        for (position, step) in authored.iter().enumerate() {
            match step {
                ast::GraphStep::Edge(step) => {
                    let bindings = self.edge_indices(step);
                    if !bindings.is_empty() {
                        let mut arms = Vec::new();
                        self.each_index(&bindings, &mut |this| {
                            let (edges, end) = this.edge(step, current.clone(), None);
                            let mut arm = vec![PathStep::Edges(edges)];
                            arm.extend(this.steps(&authored[position + 1..], end));
                            arms.push(arm);
                        });
                        steps.push(PathStep::Arms(arms));
                        break;
                    }
                    let (edges, end) = self.edge(step, current, None);
                    current = end;
                    steps.push(PathStep::Edges(edges));
                }
                ast::GraphStep::Split(split) => {
                    let id = self.split(split, current.clone());
                    steps.push(PathStep::Split(id));
                }
                // every arm starts from the vertex reached before the fan-out
                ast::GraphStep::Arms(arms) => {
                    let arms = arms.iter().map(|arm| self.steps(arm, current.clone())).collect();
                    steps.push(PathStep::Arms(arms));
                }
            }
        }
        steps
    }

    fn endpoint(&mut self, anchor: &Anchor) -> Result<ElementId> {
        match anchor {
            Anchor::Resolved(id) => Ok(*id),
            Anchor::MissingBoundary => Err(error(SrcRange::new(0, 0), "an open end belongs to a graph")),
            Anchor::Inline(element) => {
                let (first, last) = match *element {
                    ElementId::Connection(a, b) => (a, b),
                    ElementId::Edge(a) => (a, a),
                    _ => unreachable!(),
                };
                for i in first.0..=last.0 {
                    self.resolve_edge(EdgeId(i))?;
                }
                Ok(*element)
            }
            Anchor::Vertex(vertex) => Ok((*vertex).into()),
            Anchor::Join(join) => Ok(ElementId::Join(*join)),
            Anchor::Reference(expr, owner, variables) => {
                let cursor = self.cursor_in(expr, *owner, variables)?;
                let element = self.element(cursor, expr.range)?;
                if let ElementId::Edge(edge) = element {
                    if self.edge_state[edge.0] == RESOLVING {
                        return Err(error(expr.range, "circular static endpoint dependency"));
                    }
                    self.resolve_edge(edge)?;
                }
                Ok(element)
            }
        }
    }

    // reports a resolution failure once, later dependents fail without repeating it
    fn unresolved<T>(&mut self, element: ElementId, diags: Diags) -> Result<T> {
        match element {
            ElementId::Edge(id) => self.edge_state[id.0] = FAILED,
            ElementId::Split(id) => self.split_state[id.0] = FAILED,
            ElementId::Join(id) => self.join_state[id.0] = FAILED,
            ElementId::Connection(_, _) | ElementId::Vertex(_) => {}
        }
        self.errors.extend(diags);
        Err(Vec::new())
    }

    fn resolve_edge(&mut self, id: EdgeId) -> Result<()> {
        match self.edge_state[id.0] {
            RESOLVED => return Ok(()),
            FAILED => return Err(Vec::new()),
            RESOLVING => return Err(error(self.model.edges[id.0].range, "circular static endpoint dependency")),
            _ => {}
        }
        self.edge_state[id.0] = RESOLVING;
        let raw = self.raw_edges[id.0].clone();
        let source = self.endpoint(&raw.source);
        let target = self.endpoint(&raw.target);
        match both(source, target) {
            Ok((source, target)) => {
                let edge = &self.model.edges[id.0];
                let home = self
                    .model
                    .containers
                    .get(&ElementId::Edge(id))
                    .copied()
                    .map(ElementId::Vertex);
                if (edge.def.derives(kinds::Entry) && Some(source) != home)
                    || (edge.def.derives(kinds::Exit) && Some(target) != home)
                {
                    return self.unresolved(
                        ElementId::Edge(id),
                        error(edge.range, "entry and exit edges connect a graph boundary to its contents"),
                    );
                }
                if self.model.edges[id.0].def.data().is_some() && !self.model.kind_of(target).accepts(Flow::Data) {
                    let message = match target {
                        ElementId::Join(_) => "this join cannot receive a data edge directly",
                        _ => "this endpoint does not accept data",
                    };
                    let range = self.model.edges[id.0].range;
                    return self.unresolved(ElementId::Edge(id), error(range, message));
                }
                if let Some(container) = self.model.containers.get(&ElementId::Edge(id)).copied() {
                    let inside = |mut end| {
                        if let ElementId::Connection(first, _) = end {
                            end = ElementId::Edge(first);
                        }
                        while let Some(parent) = self.model.containers.get(&end) {
                            if *parent == container {
                                return true;
                            }
                            end = ElementId::Vertex(*parent);
                        }
                        false
                    };
                    let edge = &self.model.edges[id.0];
                    let entry = edge.def.derives(kinds::Entry) && source == ElementId::Vertex(container);
                    let exit = edge.def.derives(kinds::Exit) && target == ElementId::Vertex(container);
                    if !(inside(source) || entry) || !(inside(target) || exit) {
                        return self.unresolved(
                            ElementId::Edge(id),
                            error(
                                self.model.edges[id.0].range,
                                "both endpoints of an edge declared inside a graph must belong to it",
                            ),
                        );
                    }
                }
                self.model.edges[id.0].source = source;
                self.model.edges[id.0].target = target;
                self.raw_edges[id.0] = RawEdge {
                    source: Anchor::Resolved(source),
                    target: Anchor::Resolved(target),
                };
                self.edge_state[id.0] = RESOLVED;
                Ok(())
            }
            Err(diags) => self.unresolved(ElementId::Edge(id), diags),
        }
    }

    fn resolve_split(&mut self, id: SplitId) -> Result<()> {
        match self.split_state[id.0] {
            RESOLVED => return Ok(()),
            FAILED => return Err(Vec::new()),
            RESOLVING => return Err(error(self.model.splits[id.0].range, "circular static split dependency")),
            _ => {}
        }
        self.split_state[id.0] = RESOLVING;
        let raw = self.raw_splits[id.0].clone();
        let mut diags = Vec::new();
        let mut failed = false;
        match self.endpoint(&raw.source) {
            Ok(source) => self.model.splits[id.0].source = source,
            Err(more) => {
                failed = true;
                diags.extend(more);
            }
        }
        for edge in self.model.splits[id.0].branches.clone().into_iter().flatten() {
            if let Err(more) = self.resolve_edge(edge) {
                failed = true;
                diags.extend(more);
            }
        }
        if failed {
            return self.unresolved(ElementId::Split(id), diags);
        }
        self.raw_splits[id.0].source = Anchor::Resolved(self.model.splits[id.0].source);
        self.split_state[id.0] = RESOLVED;
        Ok(())
    }

    fn join_inputs(&mut self, id: JoinId, expr: &ast::Expr) -> Result<Vec<EdgeId>> {
        let mut inputs = Vec::new();
        for element in self.matched_elements(expr, Some(ElementId::Join(id)))? {
            let ElementId::Edge(edge) = element else {
                return Err(error(expr.range, "join inputs must reference edges"));
            };
            self.resolve_edge(edge)?;
            if let Some(split) = self.model.joins[id.0].split
                && self.model.edges[edge.0].split != Some(split)
            {
                return Err(error(expr.range, "join input does not belong to the attached split"));
            }
            inputs.push(edge);
        }
        Ok(inputs)
    }

    fn resolve_join(&mut self, id: JoinId) -> Result<()> {
        match self.join_state[id.0] {
            RESOLVED => return Ok(()),
            FAILED => return Err(Vec::new()),
            RESOLVING => return Err(error(self.model.joins[id.0].range, "circular static join dependency")),
            _ => {}
        }
        self.join_state[id.0] = RESOLVING;
        let raw = self.raw_joins[id.0].clone();
        let mut diags = Vec::new();
        let mut failed = false;
        let mut inputs = Vec::new();
        for expr in &raw.inputs {
            let resolved = match expr {
                RawInput::Reference(expr) => self.join_inputs(id, expr),
                RawInput::Arc(edge) => self.resolve_edge(*edge).map(|()| vec![*edge]),
            };
            match resolved {
                Ok(edges) => inputs.extend(edges),
                Err(more) => {
                    failed = true;
                    diags.extend(more);
                }
            }
        }
        match self.endpoint(&raw.target) {
            Ok(target) => self.model.joins[id.0].target = target,
            Err(more) => {
                failed = true;
                diags.extend(more);
            }
        }
        if failed {
            return self.unresolved(ElementId::Join(id), diags);
        }
        self.model.joins[id.0].inputs = inputs;
        self.join_state[id.0] = RESOLVED;
        Ok(())
    }

    fn lower_origin(&mut self, origin: RawOrigin, range: SrcRange) -> Result<PathOrigin> {
        match origin {
            RawOrigin::Vertex(anchor) => Ok(PathOrigin::Element(self.endpoint(&anchor)?)),
            RawOrigin::Selector(split, anchor) => {
                // the selector is resolved even under a failed split so its own mistake is reported
                let target = self.endpoint(&anchor);
                let resolved = self.resolve_split(split);
                let (target, ()) = both(target, resolved)?;
                if !self.model.splits[split.0]
                    .branches
                    .iter()
                    .flatten()
                    .any(|edge| self.model.edges[edge.0].target == target)
                {
                    return Err(error(range, "selector target does not belong to the attached split"));
                }
                Ok(PathOrigin::Selector { split, target })
            }
            RawOrigin::Join(id) => {
                self.resolve_join(id)?;
                Ok(PathOrigin::Join(id))
            }
        }
    }

    // every step is resolved even after a failure, `false` means a diagnostic was recorded
    fn resolve_steps(&mut self, steps: &[PathStep]) -> bool {
        let mut resolved = true;
        for step in steps {
            match step {
                PathStep::Edges(edges) => {
                    for edge in edges {
                        if let Err(diags) = self.resolve_edge(*edge) {
                            self.errors.extend(diags);
                            resolved = false;
                        }
                    }
                }
                PathStep::Split(split) => {
                    if let Err(diags) = self.resolve_split(*split) {
                        self.errors.extend(diags);
                        resolved = false;
                    }
                    let continuations: Vec<_> = self.continuations[split.0]
                        .clone()
                        .into_iter()
                        .map(|path| self.lower_path(path))
                        .collect();
                    if continuations.iter().all(Option::is_some) {
                        self.model.splits[split.0].continuations = continuations.into_iter().flatten().collect();
                    } else {
                        resolved = false;
                    }
                }
                PathStep::Arms(arms) => {
                    for arm in arms {
                        resolved &= self.resolve_steps(arm);
                    }
                }
            }
        }
        resolved
    }

    // every step is resolved even after a failure, `None` means a diagnostic was recorded
    fn lower_path(&mut self, path: RawPath) -> Option<GraphPath> {
        let origin = match self.lower_origin(path.origin, path.range) {
            Ok(origin) => Some(origin),
            Err(diags) => {
                self.errors.extend(diags);
                None
            }
        };
        let resolved = self.resolve_steps(&path.steps);
        Some(GraphPath {
            origin: origin.filter(|_| resolved)?,
            steps: path.steps,
            range: path.range,
        })
    }

    fn graph_value(&mut self, target: ElementId, range: SrcRange) -> ReferenceValue {
        let id = RefId(self.model.refs.len());
        self.model.refs.push(ResolvedRef { target, range });
        ReferenceValue {
            value: Value::GraphRef { ref_id: id, range },
            bindings: Vec::new(),
        }
    }

    fn raw_slot(&self, slot: &Slot, range: SrcRange) -> Result<ast::Expr> {
        let first = slot.path.first().ok_or_else(|| error(range, "expected field name"))?;
        // a supplied context value is written once on the definition and lowered for each element
        let (mut expr, rest) = if first == CONTEXT_VALUE {
            let key = slot.path.get(1).ok_or_else(|| error(range, "expected context key"))?;
            let value = self.supplied.get(&(slot.owner, key.clone())).cloned();
            (value.ok_or_else(|| error(range, "context value is not available"))?, 2)
        } else {
            let field = self
                .fields
                .get(&(slot.owner, slot.property))
                .and_then(|fields| fields.iter().find(|field| &field.key == first))
                .ok_or_else(|| {
                    // the name may be right and the place wrong
                    let property = !slot.property
                        && (self.fields.get(&(slot.owner, true)))
                            .is_some_and(|fields| fields.iter().any(|field| &field.key == first));
                    let member = (slot.owner.vertex())
                        .and_then(|vertex| self.model.graphs.get(&vertex))
                        .is_some_and(|graph| graph.names.contains_key(first));
                    let hint = if property {
                        format!(", `{first}` is a property, read it as `props.{first}`")
                    } else if member {
                        format!(", `{first}` is inside the graph, read it as `.({first})`")
                    } else {
                        String::new()
                    };
                    error(
                        range,
                        format!("unknown {} `{first}`{hint}", if slot.property { "property" } else { "field" }),
                    )
                })?;
            (field.value.clone(), 1)
        };
        if rest < slot.path.len()
            && let ast::ExprKind::Port(port) = &expr.kind
            && let ast::PortDirection::Give(value) = &port.direction
        {
            expr = value.clone();
        }
        for key in slot.path.iter().skip(rest) {
            let ast::ExprKind::Object(items) = &expr.kind else {
                return Err(error(range, format!("field path cannot select `{key}`")));
            };
            if items.iter().any(|item| matches!(item, ast::ObjectItem::Spread(_))) {
                return Err(error(range, "object spreads require evaluation of the containing field"));
            }
            expr = items
                .iter()
                .find_map(|item| match item {
                    ast::ObjectItem::Attr(field) if &field.key == key => Some(field.value.clone()),
                    _ => None,
                })
                .ok_or_else(|| error(range, format!("unknown object key `{key}`")))?;
        }
        Ok(expr)
    }

    fn binding(&mut self, slot: Slot, range: SrcRange) -> Result<BindingId> {
        if self.visiting.contains(&slot) {
            return Err(error(
                range,
                format!("circular field dependency through `{}`", slot.path.join(".")),
            ));
        }
        if let Some(id) = self.slots.get(&slot) {
            return Ok(*id);
        }
        let expr = self.raw_slot(&slot, range)?;
        let binding = Binding {
            owner: slot.owner,
            property: slot.property,
            path: slot.path.clone(),
            ty: self.field_type(&slot),
            value: Value::Null,
            range: expr.range,
        };
        // a field lowered again after a rule keeps its binding, so the model holds one for each field
        let id = match self.retired.remove(&slot) {
            Some(id) => {
                self.model.bindings[id.0] = binding;
                id
            }
            None => {
                self.model.bindings.push(binding);
                BindingId(self.model.bindings.len() - 1)
            }
        };
        self.slots.insert(slot.clone(), id);
        self.visiting.insert(slot.clone());
        let computed = (!slot.property)
            .then(|| self.computed.get(&(slot.owner, slot.path[0].clone())).cloned())
            .flatten();
        // in a merged object only the keys the kind supplies are the kind's expressions
        let supplied = computed.as_ref().is_some_and(|computed| match &computed.keys {
            Some(keys) => slot.path.get(1).is_some_and(|key| keys.contains(key)),
            None => true,
        });
        let outer = std::mem::replace(&mut self.computing, supplied.then(|| slot.path[0].clone()));
        let result = self.lower_binding_expr(expr, &slot);
        self.computing = outer;
        self.visiting.remove(&slot);
        let result = match result {
            Ok(value) => {
                self.model.bindings[id.0].value = value.clone();
                expr::schema_type(self.reference_value(value), self.field_type(&slot), range).map(|()| id)
            }
            Err(errors) => {
                self.slots.remove(&slot);
                Err(errors)
            }
        };
        // what goes wrong inside a kind's value is reported at the instance it was computed for
        result.map_err(|mut errors| {
            if let Some(Computed { kind, range: at, .. }) = computed.filter(|_| slot.path.len() == 1) {
                let instance = self.element_range(slot.owner);
                for diag in &mut errors {
                    let place = diag.r#where;
                    if place.source == at.source && place.start >= at.start && place.end <= at.end {
                        diag.what = format!("computed field `{}` of kind `{kind}`: {}", slot.path[0], diag.what);
                        diag.r#where = instance;
                    }
                }
            }
            errors
        })
    }

    fn lower_binding_expr(&mut self, mut expr: ast::Expr, slot: &Slot) -> Result<Value> {
        if let Some(value) = self.defaults.get(slot) {
            return Ok(value.clone());
        }
        if let ast::ExprKind::Port(port) = expr.kind {
            if slot.property || !matches!(slot.owner, ElementId::Vertex(_)) || slot.path.len() != 1 {
                return Err(error(expr.range, "ports belong on direct vertex body fields"));
            }
            match port.direction {
                ast::PortDirection::Give(value) => expr = value,
                ast::PortDirection::Take(_) | ast::PortDirection::Relay(_) => {
                    return Ok(Value::Input {
                        binding: self.slots[slot],
                        ty: self.field_type(slot),
                    });
                }
            }
        }
        if let ast::ExprKind::Object(items) = &mut expr.kind
            && items.iter().all(|item| matches!(item, ast::ObjectItem::Attr(_)))
        {
            // each explicit object field has one binding even when read through a sibling
            for item in items {
                let ast::ObjectItem::Attr(field) = item else { unreachable!() };
                field.value.kind = ast::ExprKind::Ref {
                    path: vec![field.key.clone()],
                };
            }
            return expr::lower(expr, &self.functions.clone(), &mut |expr| {
                let ast::ExprKind::Ref { path } = expr.kind else {
                    unreachable!()
                };
                let mut child = slot.clone();
                child.path.extend(path);
                let id = self.binding(child.clone(), expr.range)?;
                let value = self.model.bindings[id.0].value.clone();
                if expr::static_value(&value) {
                    return Ok(ReferenceValue {
                        value,
                        bindings: Vec::new(),
                    });
                }
                self.finish(Cursor::Slot(child), expr.range)
            });
        }
        expr::lower(expr, &self.functions.clone(), &mut |expr| {
            self.resolve_value(expr, Some(slot.owner))
        })
    }

    fn finish(&mut self, cursor: Cursor, range: SrcRange) -> Result<ReferenceValue> {
        match cursor {
            Cursor::Family(key, prefix) => {
                let members = self.families[&key].elements(&prefix);
                let elem = members
                    .into_iter()
                    .map(|id| ArrayElem::Item(self.graph_value(id, range).value))
                    .collect();
                Ok(self.reference_value(Value::Array(Array { elem })))
            }
            Cursor::Element(element) => Ok(self.graph_value(element, range)),
            Cursor::Slot(slot) => {
                let input = self.input_role(slot.owner, slot.property, &slot.path);
                let output = !slot.property
                    && self.kind_schema(slot.owner).is_some_and(|kind| {
                        kind.fields
                            .iter()
                            .any(|field| slot.path.first() == Some(&field.name) && field.role.as_deref() == Some("output"))
                    });
                let id = self.binding(slot, range)?;
                let value = self.model.bindings[id.0].value.clone();
                if !input && !output && expr::static_value(&value) {
                    Ok(ReferenceValue {
                        value,
                        bindings: Vec::new(),
                    })
                } else {
                    Ok(self.reference_value(Value::BindingRef(id, range)))
                }
            }
            Cursor::Value(value) => Ok(value),
            Cursor::Context(owner, path) => Ok(ReferenceValue {
                value: Value::Context { owner, path },
                bindings: Vec::new(),
            }),
            Cursor::Properties(element) => {
                let fields = self.fields.get(&(element, true)).cloned().unwrap_or_default();
                let mut values = Vec::new();
                for field in fields {
                    let value = self
                        .finish(
                            Cursor::Slot(Slot {
                                owner: element,
                                property: true,
                                path: vec![field.key.clone()],
                            }),
                            field.range,
                        )?
                        .value;
                    values.push(ObjectField { key: field.key, value });
                }
                Ok(self.reference_value(Value::Object(Object { elem: values })))
            }
        }
    }

    fn element(&mut self, cursor: Cursor, range: SrcRange) -> Result<ElementId> {
        if let Cursor::Element(element) = cursor {
            return Ok(element);
        }
        let mut value = self.finish(cursor, range)?.value;
        let mut visited = HashSet::new();
        loop {
            match value {
                Value::GraphRef { ref_id, .. } => return Ok(self.model.refs[ref_id.0].target),
                Value::BindingRef(id, _) if visited.insert(id) => value = self.model.bindings[id.0].value.clone(),
                _ => return Err(error(range, "expected a statically resolved graph reference")),
            }
        }
    }

    fn source_read(&mut self, owner: ElementId, source: &Anchor, range: SrcRange) -> Result<Cursor> {
        if !self.source_reads.insert(owner) {
            return Err(error(range, "circular static endpoint dependency"));
        }
        let result = self.endpoint(source).map(Cursor::Element);
        self.source_reads.remove(&owner);
        result
    }

    fn member(&mut self, cursor: Cursor, name: &str, range: SrcRange) -> Result<Cursor> {
        // an action record names who emitted it under `component`
        if name == "member"
            && let Cursor::Value(read) = &cursor
            && let Value::Index { target, .. } = &read.value
            && matches!(&**target, Value::Context { path, .. } if path.first().is_some_and(|key| key == "actions"))
        {
            return Err(error(range, "an action has no `member`, use `component`"));
        }
        match cursor {
            Cursor::Family(_, _) if name == "members" => self.finish(cursor, range).map(Cursor::Value),
            Cursor::Family(_, _) => Err(error(range, "a family has a members array")),
            Cursor::Element(element) if name == "props" => Ok(Cursor::Properties(element)),
            Cursor::Element(element) if name == "kind" && !matches!(element, ElementId::Connection(_, _)) => {
                let kind = match element {
                    ElementId::Vertex(id) => &self.model.vertices[id.0].kind,
                    ElementId::Edge(id) => &self.model.edges[id.0].kind,
                    ElementId::Split(id) => &self.model.splits[id.0].kind,
                    ElementId::Join(id) => &self.model.joins[id.0].kind,
                    ElementId::Connection(_, _) => unreachable!("a connection has no single kind"),
                };
                let target = self.model.definition_names.get(kind).and_then(|ids| ids.first().copied());
                let target = target.ok_or_else(|| error(range, format!("unknown kind `{kind}`")))?;
                Ok(Cursor::Value(ReferenceValue {
                    value: Value::DefinitionRef { target, range },
                    bindings: Vec::new(),
                }))
            }
            // what a keeping vertex holds is what the environment says it is when it is read
            Cursor::Element(ElementId::Vertex(vertex))
                if self.model.vertices[vertex.0].def.container().is_some_and(|held| held.keeps()) =>
            {
                Ok(Cursor::Context(ElementId::Vertex(vertex), vec![name.to_owned()]))
            }
            Cursor::Element(ElementId::Vertex(vertex)) => Ok(Cursor::Slot(Slot {
                owner: ElementId::Vertex(vertex),
                property: false,
                path: vec![name.to_owned()],
            })),
            Cursor::Properties(owner) => Ok(Cursor::Slot(Slot {
                owner,
                property: true,
                path: vec![name.to_owned()],
            })),
            Cursor::Context(owner, mut path) => {
                path.push(name.to_owned());
                Ok(Cursor::Context(owner, path))
            }
            Cursor::Element(ElementId::Edge(edge)) => match name {
                "hyperedge" => {
                    self.resolve_edge(edge)?;
                    Ok(Cursor::Value(
                        self.reference_value(Value::Bool(self.model.is_hyperedge(edge))),
                    ))
                }
                "tail" | "head" | "vertices" => self.hyperedge_members(edge, name, range),
                "source" | "left" if (name == "source") == (self.model.edges[edge.0].direction == Direction::Directed) => {
                    let source = self.raw_edges[edge.0].source.clone();
                    self.source_read(ElementId::Edge(edge), &source, range)
                }
                "target" | "right" if (name == "target") == (self.model.edges[edge.0].direction == Direction::Directed) => {
                    self.resolve_edge(edge)?;
                    Ok(Cursor::Element(self.model.edges[edge.0].target))
                }
                "scope" => Ok(Cursor::Context(ElementId::Edge(edge), Vec::new())),
                _ => Err(error(range, format!("unknown edge accessor `{name}`"))),
            },
            Cursor::Element(ElementId::Split(split)) => match name {
                "source" => {
                    let source = self.raw_splits[split.0].source.clone();
                    self.source_read(ElementId::Split(split), &source, range)
                }
                "branches" => {
                    self.resolve_split(split)?;
                    let mut paths = Vec::new();
                    for edges in self.model.splits[split.0].branches.clone() {
                        let elem = edges
                            .into_iter()
                            .map(|edge| ArrayElem::Item(self.graph_value(ElementId::Edge(edge), range).value))
                            .collect();
                        paths.push(ArrayElem::Item(Value::Array(Array { elem })));
                    }
                    Ok(Cursor::Value(ReferenceValue {
                        value: Value::Array(Array { elem: paths }),
                        bindings: Vec::new(),
                    }))
                }
                "paths" => Err(error(range, "unknown split accessor `paths`, use `branches`")),
                _ => Err(error(range, format!("unknown split accessor `{name}`"))),
            },
            Cursor::Slot(slot) => {
                let mut child = slot.clone();
                child.path.push(name.to_owned());
                if self.raw_slot(&child, range).is_ok() {
                    return Ok(Cursor::Slot(child));
                }
                // graph-valued fields keep the referenced identity when followed
                let value = self.finish(Cursor::Slot(slot.clone()), range)?;
                if let Value::GraphRef { ref_id, .. } = value.value {
                    return self.member(Cursor::Element(self.model.refs[ref_id.0].target), name, range);
                }
                Ok(Cursor::Value(expr::index(value, Value::Str(name.to_owned()), range)?))
            }
            Cursor::Value(value) => {
                if let Value::GraphRef { ref_id, .. } = value.value {
                    self.member(Cursor::Element(self.model.refs[ref_id.0].target), name, range)
                } else {
                    Ok(Cursor::Value(expr::index(value, Value::Str(name.to_owned()), range)?))
                }
            }
            Cursor::Element(ElementId::Connection(_, _)) => {
                Err(error(range, "select one named parallel edge to read its properties"))
            }
            Cursor::Element(ElementId::Join(_)) => Err(error(range, "joins have no value accessors")),
        }
    }

    fn named_cursor(&self, name: &str, owner: Option<ElementId>) -> Option<Cursor> {
        let mut scope = owner.and_then(|id| {
            id.vertex()
                .filter(|n| self.model.graphs.contains_key(n))
                .or_else(|| self.model.containers.get(&id).copied())
        });
        loop {
            let key = (scope, name.to_owned());
            if self.families.contains_key(&key) {
                return Some(Cursor::Family(key, Vec::new()));
            }
            let names = scope.map(|id| &self.model.graphs[&id].names).unwrap_or(&self.model.names);
            if let Some(id) = names.get(name) {
                return Some(Cursor::Element(*id));
            }
            scope = self.model.containers.get(&ElementId::Vertex(scope?)).copied();
        }
    }

    fn cursor(&mut self, expr: &ast::Expr, owner: Option<ElementId>) -> Result<Cursor> {
        let variables = owner
            .and_then(|id| self.element_indices.get(&id))
            .cloned()
            .unwrap_or_default();
        self.cursor_in(expr, owner, &variables)
    }

    fn graph_boundary(&mut self, cursor: Cursor, kind: ast::GraphReferenceKind, range: SrcRange) -> Result<Cursor> {
        if let Cursor::Family(ref key, _) = cursor {
            if self.families[key].vertex != (kind == ast::GraphReferenceKind::Vertex) {
                return Err(error(range, "reference boundary does not match the family"));
            }
            return Ok(cursor);
        }
        let element = self.element(cursor, range)?;
        let valid = match kind {
            ast::GraphReferenceKind::Vertex => matches!(element, ElementId::Vertex(_)),
            ast::GraphReferenceKind::Edge => {
                matches!(
                    element,
                    ElementId::Edge(_) | ElementId::Connection(_, _) | ElementId::Split(_) | ElementId::Join(_)
                )
            }
        };
        if !valid {
            return Err(error(range, "reference boundary does not match the graph element kind"));
        }
        Ok(Cursor::Element(element))
    }

    fn graph_member(&mut self, cursor: Cursor, name: &str, kind: ast::GraphReferenceKind, range: SrcRange) -> Result<Cursor> {
        let owner = self.element(cursor, range)?;
        if let ElementId::Vertex(id) = owner
            && let Some(graph) = self.model.graphs.get(&id)
        {
            let key = (Some(id), name.to_owned());
            if let Some(family) = self.families.get(&key) {
                if family.vertex != (kind == ast::GraphReferenceKind::Vertex) {
                    return Err(error(range, "reference boundary does not match the family"));
                }
                return Ok(Cursor::Family(key, Vec::new()));
            }
            let member = graph
                .names
                .get(name)
                .copied()
                .ok_or_else(|| error(range, format!("unknown graph member `{name}`")))?;
            if member.vertex().is_some() != (kind == ast::GraphReferenceKind::Vertex) {
                return Err(error(range, "reference boundary does not match the graph member"));
            }
            return Ok(Cursor::Element(member));
        }
        if kind == ast::GraphReferenceKind::Vertex {
            return Err(error(range, "only a graph has vertex members"));
        }
        let Some(ElementId::Edge(edge)) = self.model.lookup(name, Some(owner)) else {
            return Err(error(range, format!("unresolved edge `{name}`")));
        };
        match owner {
            ElementId::Split(split) if self.model.edges[edge.0].split != Some(split) => {
                return Err(error(range, "qualified edge is not a member of that split"));
            }
            ElementId::Join(join) => {
                self.resolve_join(join)?;
                if !self.model.joins[join.0].inputs.contains(&edge) {
                    return Err(error(range, "qualified edge is not an input of that join"));
                }
            }
            ElementId::Split(_) => {}
            _ => return Err(error(range, "qualified edge lookup requires a split or join")),
        }
        Ok(Cursor::Element(ElementId::Edge(edge)))
    }

    fn cursor_in(&mut self, expr: &ast::Expr, owner: Option<ElementId>, variables: &IndexValues) -> Result<Cursor> {
        match &expr.kind {
            ast::ExprKind::Ref { path } => {
                let name = path.first().ok_or_else(|| error(expr.range, "empty reference"))?;
                let mut cursor = match name.as_str() {
                    "self" => match owner {
                        Some(ElementId::Vertex(vertex)) => Cursor::Element(ElementId::Vertex(vertex)),
                        _ => return Err(error(expr.range, "self requires a vertex-owned expression")),
                    },
                    "context" => {
                        let owner = owner.ok_or_else(|| error(expr.range, "context requires an owning graph element"))?;
                        self.context_reads.push((owner, path[1..].to_vec(), expr.range));
                        Cursor::Context(owner, Vec::new())
                    }
                    "source" | "target" | "left" | "right" => {
                        let element = owner.ok_or_else(|| error(expr.range, "endpoint access requires an edge or split"))?;
                        if !matches!(element, ElementId::Edge(_) | ElementId::Split(_)) {
                            return Err(error(expr.range, "endpoint access requires an edge or split"));
                        }
                        self.member(Cursor::Element(element), name, expr.range)?
                    }
                    _ if self.computing.is_some() => {
                        return Err(error(
                            expr.range,
                            format!("a computed field reads self and context, `{name}` is not available to a kind"),
                        ));
                    }
                    _ => {
                        if let Some(id) = RuleBindings::lookup(self.pattern_scopes.iter().rev(), name, expr.range)? {
                            Cursor::Element(id)
                        } else if let Some((_, value)) = variables.iter().rev().find(|(v, _)| v == name) {
                            Cursor::Value(self.reference_value(Value::Num(Number::Int(*value))))
                        } else {
                            let field_scopes = owner.and_then(|id| self.rule_fields.get(&id)).into_iter().flatten();
                            RuleBindings::lookup(field_scopes.chain(&self.rule_scope), name, expr.range)?
                                .map(Cursor::Element)
                                .or_else(|| self.named_cursor(name, owner))
                                .ok_or_else(|| error(expr.range, format!("unresolved graph name `{name}`")))?
                        }
                    }
                };
                for name in path.iter().skip(1) {
                    cursor = self.member(cursor, name, expr.range)?
                }
                Ok(cursor)
            }
            ast::ExprKind::GraphRef { kind, target } => {
                let cursor = match &target.kind {
                    ast::ExprKind::PatternRef(pattern) => self.singular_pattern(pattern, owner)?,
                    // parentheses name a vertex, so arithmetic inside them was meant as grouping
                    ast::ExprKind::Unary { .. } | ast::ExprKind::Binary { .. } | ast::ExprKind::Num(_)
                        if *kind == ast::GraphReferenceKind::Vertex =>
                    {
                        return Err(error(
                            expr.range,
                            "parentheses name a vertex, group an expression with `${ }`",
                        ));
                    }
                    // a condition that picks a vertex names one, and any other was meant as grouping
                    ast::ExprKind::Cond { .. } if *kind == ast::GraphReferenceKind::Vertex => {
                        let grouped = || error(expr.range, "parentheses name a vertex, group an expression with `${ }`");
                        let cursor = self.cursor_in(target, owner, variables).map_err(|_| grouped())?;
                        if self.element(cursor.clone(), expr.range).is_err() {
                            return Err(grouped());
                        }
                        cursor
                    }
                    _ => self.cursor_in(target, owner, variables)?,
                };
                self.graph_boundary(cursor, *kind, expr.range)
            }
            ast::ExprKind::GraphMember { target, name, kind } => {
                let cursor = self.cursor_in(target, owner, variables)?;
                self.graph_member(cursor, name, *kind, expr.range)
            }
            ast::ExprKind::PatternRef(_) if self.computing.is_some() => Err(error(
                expr.range,
                "a computed field reads self and context, a graph pattern is not available to a kind",
            )),
            ast::ExprKind::PatternRef(pattern) => {
                if pattern.access.is_none() {
                    let rows = self.pattern_values(pattern, owner)?;
                    return Ok(Cursor::Value(self.reference_value(rows)));
                }
                self.singular_pattern(pattern, owner)
            }
            ast::ExprKind::Index { target, index } => {
                let cursor = self.cursor_in(target, owner, variables)?;
                let index = expr::lower((**index).clone(), &self.functions.clone(), &mut |expr| {
                    self.resolve_in(expr, owner, variables)
                })?;
                if let (Cursor::Family(key, prefix), Value::Num(Number::Int(n))) = (&cursor, &index) {
                    let mut tuple = prefix.clone();
                    tuple.push(*n);
                    let family = &self.families[key];
                    if tuple.len() < family.dimensions && family.members.keys().any(|k| k.starts_with(&tuple)) {
                        return Ok(Cursor::Family(key.clone(), tuple));
                    }
                    return family
                        .members
                        .get(&tuple)
                        .copied()
                        .map(Cursor::Element)
                        .ok_or_else(|| error(expr.range, format!("unknown member of family `{}` at {tuple:?}", key.1)));
                }
                if let Value::Str(name) = &index {
                    return self.member(cursor, name, expr.range);
                }
                if matches!(cursor, Cursor::Family(_, _)) {
                    return Err(error(expr.range, "a family index must be a compile-time integer"));
                }
                let mut value = self.finish(cursor, expr.range)?;
                value.bindings.extend(self.reference_value(index.clone()).bindings);
                Ok(Cursor::Value(expr::index(value, index, expr.range)?))
            }
            ast::ExprKind::Slice { target, start, end } => {
                let cursor = self.cursor_in(target, owner, variables)?;
                let value = self.finish(cursor, expr.range)?;
                let start = start
                    .as_ref()
                    .map(|expr| {
                        expr::lower((**expr).clone(), &self.functions.clone(), &mut |expr| {
                            self.resolve_in(expr, owner, variables)
                        })
                    })
                    .transpose()?;
                let end = end
                    .as_ref()
                    .map(|expr| {
                        expr::lower((**expr).clone(), &self.functions.clone(), &mut |expr| {
                            self.resolve_in(expr, owner, variables)
                        })
                    })
                    .transpose()?;
                let mut value = value;
                for bound in start.iter().chain(end.iter()) {
                    value.bindings.extend(self.reference_value(bound.clone()).bindings);
                }
                Ok(Cursor::Value(expr::slice(value, start, end, expr.range)?))
            }
            _ => {
                let value = expr::lower(expr.clone(), &self.functions.clone(), &mut |expr| {
                    self.resolve_in(expr, owner, variables)
                })?;
                Ok(Cursor::Value(self.reference_value(value)))
            }
        }
    }

    fn resolve_value(&mut self, expr: ast::Expr, owner: Option<ElementId>) -> Result<ReferenceValue> {
        let variables = owner
            .and_then(|id| self.element_indices.get(&id))
            .cloned()
            .unwrap_or_default();
        self.resolve_in(expr, owner, &variables)
    }

    fn resolve_in(&mut self, expr: ast::Expr, owner: Option<ElementId>, variables: &IndexValues) -> Result<ReferenceValue> {
        if let ast::ExprKind::Spread(operand) = &expr.kind
            && let ast::ExprKind::PatternRef(pattern) = &operand.kind
        {
            if pattern.props.iter().any(|p| p.key == "select") {
                let rows = self.pattern_values(pattern, owner)?;
                return Ok(self.reference_value(rows));
            }
            let elements = self.pattern_ids(pattern, owner)?;
            let elem = elements
                .into_iter()
                .map(|element| ArrayElem::Item(self.match_value(element, expr.range)))
                .collect();
            return Ok(self.reference_value(Value::Array(Array { elem })));
        }
        let cursor = self.cursor_in(&expr, owner, variables)?;
        self.finish(cursor, expr.range)
    }

    fn prepare_constraints(&mut self, group: &GraphPattern, definitions: bool, nested: bool) -> Result<()> {
        let mut keys = BTreeSet::new();
        for prop in &group.props {
            if nested && !matches!(prop.key.as_str(), "filter" | "shortest") {
                return Err(error(prop.range, format!("{} belongs to the outer pattern", prop.key)));
            }
            if !keys.insert(&prop.key) {
                return Err(error(prop.range, "duplicate pattern property"));
            }
            if !matches!(
                prop.key.as_str(),
                "shortest" | "select" | "filter" | "from" | "group" | "having" | "distinct" | "order" | "limit"
            ) {
                return Err(error(prop.range, "unknown pattern property"));
            }
        }

        for path in &group.paths {
            if let Some(start) = &path.start {
                self.prepare_endpoint(start, definitions)?;
            }
            for part in &path.parts {
                match part {
                    PatternPart::Group(group) => self.prepare_constraints(group, definitions, true)?,
                    PatternPart::Step(step) => {
                        for edge in &step.edges {
                            self.prepare_kind(edge, &[Construct::Edge], definitions)?;
                        }
                        self.prepare_endpoint(&step.target, definitions)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn prepare_endpoint(&mut self, endpoint: &GraphPatternVertex, definitions: bool) -> Result<()> {
        match endpoint {
            GraphPatternVertex::Constraint(c) => {
                if let Some(count) = c.count {
                    return Err(error(count.range, "repeat the edge or the group that leads to this vertex"));
                }
                let constructs: &[Construct] = match c.wrapper {
                    ast::GraphReferenceKind::Vertex => &[Construct::Vertex],
                    ast::GraphReferenceKind::Edge => &[Construct::Edge, Construct::Split, Construct::Join],
                };
                if definitions && c.wrapper == ast::GraphReferenceKind::Vertex {
                    if matches!(c.kind.as_str(), "schema" | "context") {
                        return Ok(());
                    }
                    self.prepare_kind(
                        c,
                        &[Construct::Vertex, Construct::Edge, Construct::Split, Construct::Join],
                        false,
                    )
                } else {
                    self.prepare_kind(c, constructs, definitions)
                }
            }
            GraphPatternVertex::Reference(_) => Ok(()),
            GraphPatternVertex::Set(members, _) => {
                for member in members {
                    self.prepare_endpoint(member, definitions)?;
                }
                Ok(())
            }
        }
    }

    fn prepare_kind(&mut self, c: &GraphPatternConstraint, constructs: &[Construct], definitions: bool) -> Result<()> {
        if definitions && c.wrapper == ast::GraphReferenceKind::Edge && Relation::named(&c.kind).is_some() {
            return Ok(());
        }
        let kind = self
            .model
            .kind_names
            .get(&c.kind)
            .map(|id| self.model.kinds[id.0].def.clone())
            .or_else(|| constructs.iter().find_map(|&category| kinds::named(category, &c.kind)))
            .filter(|kind| constructs.contains(&kind.description().construct))
            .ok_or_else(|| {
                let built_in = kinds::all();
                let known = (built_in.iter())
                    .filter(|kind| constructs.contains(&kind.description().construct))
                    .map(|kind| kind.name())
                    .chain(
                        (self.model.kinds.iter())
                            .filter(|kind| constructs.contains(&kind.construct))
                            .map(|kind| kind.name.as_str()),
                    );
                let hint = suggestion(&c.kind, known);
                error(
                    c.kind_range,
                    format!("unknown pattern kind `{}` for this boundary{hint}", c.kind),
                )
            })?;
        self.pattern_kinds.insert((c.kind_range.source, c.kind_range.start), kind);
        Ok(())
    }

    fn pattern_kind_matches(&self, actual: &KindDef, c: &GraphPatternConstraint) -> bool {
        let Some(expected) = self.pattern_kinds.get(&(c.kind_range.source, c.kind_range.start)) else {
            return false;
        };
        actual.description().construct == expected.description().construct
            && if c.exact {
                actual.name() == expected.name()
            } else {
                actual.derives_name(expected.name())
            }
    }

    fn visible_from(&self, element: ElementId, owner: Option<ElementId>) -> bool {
        let Some(&home) = self.model.containers.get(&element) else {
            return true;
        };
        let around = owner.and_then(|reader| self.model.containers.get(&reader)).copied();
        let mut inner = Some(home);
        while inner != around {
            let Some(graph) = inner else {
                break;
            };
            inner = self.model.containers.get(&ElementId::Vertex(graph)).copied();
        }
        if inner == around {
            return true;
        }
        let mut reader = owner;
        while reader != Some(ElementId::Vertex(home)) {
            let Some(parent) = reader.and_then(|r| self.model.containers.get(&r)).copied() else {
                return false;
            };
            reader = Some(ElementId::Vertex(parent));
        }
        true
    }

    fn matches_constraint(
        &mut self,
        element: ElementId,
        constraint: &ast::GraphPatternConstraint,
        owner: Option<ElementId>,
    ) -> Result<bool> {
        if !self.pattern_kind_matches(&self.model.kind_of(element), constraint) {
            return Ok(false);
        }
        for prop in constraint.props.as_deref().unwrap_or(&[]) {
            let slot = Slot {
                owner: element,
                property: true,
                path: vec![prop.key.clone()],
            };
            if self.raw_slot(&slot, prop.range).is_err() {
                return Ok(false);
            }
            let id = self.binding(slot, prop.range)?;
            let actual = self.model.bindings[id.0].value.clone();
            let expected = expr::lower(prop.value.clone(), &self.functions.clone(), &mut |expr| {
                self.resolve_value(expr, owner)
            })?;
            if !expr::constant(&actual) || !expr::constant(&expected) {
                return Err(error(
                    prop.range,
                    "pattern property constraints must be statically comparable",
                ));
            }
            if !same_value(&actual, &expected) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn match_vertex(&self, id: MatchId) -> bool {
        match id {
            MatchId::Instance(id) => id.vertex().is_some(),
            MatchId::Definition(id) => !matches!(self.model.definitions[id.0], DefinitionElement::Relationship { .. }),
        }
    }

    fn definition_matches(&self, id: DefinitionId, c: &GraphPatternConstraint) -> bool {
        if self.match_vertex(MatchId::Definition(id)) != (c.wrapper == ast::GraphReferenceKind::Vertex)
            || c.props.as_ref().is_some_and(|props| !props.is_empty())
        {
            return false;
        }
        let kind = match &self.model.definitions[id.0] {
            DefinitionElement::Kind(id) => &self.model.kinds[id.0].def,
            DefinitionElement::Builtin(kind) => kind,
            DefinitionElement::Schema(_) => return c.kind == "schema",
            DefinitionElement::Context => return c.kind == "context",
            DefinitionElement::Relationship { kind, .. } => return kind == &c.kind || !c.exact && c.kind == "edge",
        };
        self.pattern_kind_matches(kind, c)
    }

    fn definition_reference(&self, expr: &ast::Expr) -> Result<&[DefinitionId]> {
        if let ast::ExprKind::GraphRef {
            target,
            kind: ast::GraphReferenceKind::Vertex,
        } = &expr.kind
            && let ast::ExprKind::Ref { path } = &target.kind
            && let [name] = path.as_slice()
        {
            return self
                .model
                .definition_names
                .get(name)
                .map(Vec::as_slice)
                .ok_or_else(|| error(target.range, format!("unknown definition `{name}`")));
        }
        Err(error(expr.range, "expected a definition name in parentheses"))
    }

    fn endpoint_references(&mut self, expr: &ast::Expr, owner: Option<ElementId>, trail: &Trail<'_>) -> Result<Vec<MatchId>> {
        if trail.definitions {
            if let ast::ExprKind::GraphRef { kind, target } = &expr.kind
                && let ast::ExprKind::Ref { path } = &target.kind
                && let [name] = path.as_slice()
                && let Some(id) = trail.names.get(name.as_str())
            {
                if self.match_vertex(*id) != (*kind == ast::GraphReferenceKind::Vertex) {
                    return Err(error(expr.range, "reference boundary does not match the capture"));
                }
                return Ok(vec![*id]);
            }
            return Ok(self
                .definition_reference(expr)?
                .iter()
                .copied()
                .map(MatchId::Definition)
                .collect());
        }

        let values = trail
            .names
            .iter()
            .map(|(&name, id)| Ok((name.to_owned(), vec![id.instance(expr.range)?])))
            .collect::<Result<_>>()?;
        self.pattern_scopes.push(RuleBindings {
            range: expr.range,
            values: Rc::new(values),
        });
        let result = self.cursor(expr, owner).and_then(|cursor| self.element(cursor, expr.range));
        self.pattern_scopes.pop();
        Ok(vec![MatchId::Instance(result?)])
    }

    fn pattern_trails<'p>(&mut self, pattern: &'p GraphPattern, owner: Option<ElementId>) -> Result<Vec<Trail<'p>>> {
        let definitions = match pattern.props.iter().find(|p| p.key == "from") {
            None => false,
            Some(prop) if matches!(&prop.value.kind, ast::ExprKind::Str(s) if s == "definitions") => true,
            Some(prop) => return Err(error(prop.value.range, "from requires the string `definitions`")),
        };
        self.prepare_constraints(pattern, definitions, false)?;
        validate_names(pattern, &mut BTreeSet::new());
        self.pattern_group(
            pattern,
            Trail {
                definitions,
                ..Trail::default()
            },
            owner,
        )
    }

    fn match_value(&mut self, id: MatchId, range: SrcRange) -> Value {
        match id {
            MatchId::Instance(id) => self.graph_value(id, range).value,
            MatchId::Definition(target) => Value::DefinitionRef { target, range },
        }
    }

    fn rule_matches(&mut self, pattern: &GraphPattern) -> Result<Vec<BTreeMap<String, Vec<ElementId>>>> {
        if let Some(prop) = pattern
            .props
            .iter()
            .find(|p| !matches!(p.key.as_str(), "filter" | "shortest" | "from"))
        {
            return Err(error(prop.range, "a rewrite acts on its match bindings"));
        }
        let mut matches = Vec::new();
        let mut seen = BTreeSet::new();
        for trail in self.pattern_trails(pattern, None)? {
            let captures: BTreeMap<_, _> = trail
                .captures
                .into_iter()
                .chain(trail.routes)
                .map(|(n, v)| {
                    Ok((
                        n.to_owned(),
                        v.into_iter().map(|id| id.instance(pattern.range)).collect::<Result<_>>()?,
                    ))
                })
                .collect::<Result<_>>()?;
            if seen.insert((trail.elements, captures.clone())) {
                matches.push(captures);
            }
        }
        Ok(matches)
    }

    fn singular_pattern(&mut self, pattern: &GraphPattern, owner: Option<ElementId>) -> Result<Cursor> {
        let found = self.pattern_ids(pattern, owner)?;
        match found.as_slice() {
            [MatchId::Instance(one)] => Ok(Cursor::Element(*one)),
            [id] => {
                let value = self.match_value(*id, pattern.range);
                Ok(Cursor::Value(self.reference_value(value)))
            }
            _ => Err(error(
                pattern.range,
                format!(
                    "pattern reference selects {} distinct graph elements, expected one",
                    found.len()
                ),
            )),
        }
    }

    fn pattern_ids(&mut self, pattern: &GraphPattern, owner: Option<ElementId>) -> Result<Vec<MatchId>> {
        if self.computing.is_some() {
            return Err(error(
                pattern.range,
                "a computed field reads self and context, a graph pattern is not available to a kind",
            ));
        }
        if pattern.access.is_none() && !pattern.props.iter().any(|p| p.key == "select") {
            return Err(error(
                pattern.range,
                "select a graph element with select or a pattern accessor",
            ));
        }
        let values = self.query_results(pattern, owner)?;
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        for value in values {
            let ids = match value {
                Value::Array(array) if pattern.access.is_some() => array
                    .elem
                    .into_iter()
                    .map(|item| match item {
                        ArrayElem::Item(value) => self.selected_id(value, pattern.range),
                        _ => Err(error(pattern.range, "expected a captured graph element")),
                    })
                    .collect::<Result<Vec<_>>>()?,
                value => vec![self.selected_id(value, pattern.range)?],
            };
            found.extend(ids.into_iter().filter(|id| seen.insert(*id)));
        }
        Ok(found)
    }

    fn pattern_group<'p>(
        &mut self,
        group: &'p GraphPattern,
        seed: Trail<'p>,
        owner: Option<ElementId>,
    ) -> Result<Vec<Trail<'p>>> {
        let (min, max) = bounds(group.count);
        let mut found = Vec::new();
        let mut frontier = vec![(seed.clone(), false)];
        let mut depth = 0;
        while !frontier.is_empty() {
            let mut next = Vec::new();
            for (trail, padded) in frontier {
                if depth >= min || padded {
                    found.push(trail.clone());
                }
                if depth == max {
                    continue;
                }
                for mut matched in self.pattern_paths(group, &trail, owner)? {
                    if group.count.is_some() {
                        matched.names = seed.names.clone();
                    }
                    // An empty repetition can fill any remaining lower bound.
                    let stable = matched.end == trail.end
                        && matched.edges.len() == trail.edges.len()
                        && matched.elements[trail.elements.len()..]
                            .iter()
                            .all(|e| trail.elements.contains(e))
                        && matched.captures.iter().all(|(name, values)| {
                            trail
                                .captures
                                .get(name)
                                .is_some_and(|before| values[before.len()..].iter().all(|v| before.contains(v)))
                        });
                    if !(stable && padded) {
                        next.push((matched, padded || stable));
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            depth += 1;
            frontier = next;
        }
        if group.count.is_some() {
            let mut names = seed.names.keys().copied().collect();
            validate_names(group, &mut names);
            for trail in &mut found {
                trail.repeated.extend(
                    trail
                        .captures
                        .keys()
                        .copied()
                        .filter(|name| !seed.captures.contains_key(name)),
                );
                for &name in &names {
                    if !group.names_path(name) && !seed.names.contains_key(name) {
                        trail.repeated.insert(name);
                        trail.captures.entry(name).or_default();
                    }
                }
            }
        }
        if let Some(name) = group.name.as_deref() {
            for trail in &mut found {
                let route = trail.routes.entry(name).or_default();
                if group.paths.first().is_some_and(|path| path.start.is_none()) && route.last().copied() != seed.end {
                    route.extend(seed.end);
                }
                route.extend_from_slice(&trail.elements[seed.elements.len()..]);
            }
        }
        // a none group has already filtered the matches it rules out
        if group.kind != ast::PatternKind::None {
            found = self.filter_trails(group, found, owner)?;
        }
        self.shortest_trails(group, &seed, &mut found)?;
        Ok(found)
    }

    fn filter_trails<'p>(
        &mut self,
        group: &GraphPattern,
        found: Vec<Trail<'p>>,
        owner: Option<ElementId>,
    ) -> Result<Vec<Trail<'p>>> {
        let Some(filter) = group.props.iter().find(|p| p.key == "filter") else {
            return Ok(found);
        };
        let mut filtered = Vec::new();
        for trail in found {
            let row = self.match_row(&trail, filter.range);
            let value = self.query_expr(&filter.value, &row, None, owner)?;
            match value {
                Value::Bool(true) => filtered.push(trail),
                Value::Bool(false) => (),
                _ => return Err(error(filter.value.range, "filter requires a constant boolean")),
            }
        }
        Ok(filtered)
    }

    fn shortest_trails(&mut self, group: &GraphPattern, seed: &Trail<'_>, trails: &mut Vec<Trail<'_>>) -> Result<()> {
        let Some(prop) = group.props.iter().find(|p| p.key == "shortest") else {
            return Ok(());
        };
        let property = match &prop.value.kind {
            ast::ExprKind::Bool(true) => None,
            ast::ExprKind::Str(name) => Some(name),
            _ => {
                return Err(error(
                    prop.range,
                    "shortest requires true or the name of a numeric edge property",
                ));
            }
        };
        let mut costs = BTreeMap::new();
        let mut scores = Vec::with_capacity(trails.len());
        for trail in trails.iter() {
            let mut score = TrailCost::Integer(0);
            for id in trail.edges.difference(&seed.edges) {
                let cost = if let Some(name) = property {
                    if let std::collections::btree_map::Entry::Vacant(entry) = costs.entry(*id) {
                        let slot = Slot {
                            owner: id.instance(prop.range)?,
                            property: true,
                            path: vec![name.clone()],
                        };
                        let binding = self.binding(slot, prop.range)?;
                        let cost = match self.model.bindings[binding.0].value {
                            Value::Num(Number::Int(n)) => TrailCost::Integer(i128::from(n)),
                            Value::Num(Number::Float(n)) => TrailCost::Float(n),
                            _ => {
                                return Err(error(
                                    prop.range,
                                    format!("shortest requires a constant numeric edge property `{name}`"),
                                ));
                            }
                        };
                        entry.insert(cost);
                    }
                    costs[id]
                } else {
                    TrailCost::Integer(1)
                };
                score = score.add(cost);
            }
            if !score.float().is_finite() {
                return Err(error(prop.range, "shortest path cost exceeds the numeric range"));
            }
            scores.push(score);
        }
        if let Some(best) = scores.iter().copied().min_by(|a, b| a.compare(*b)) {
            let mut scores = scores.into_iter();
            trails.retain(|_| scores.next().unwrap().compare(best).is_eq());
        }
        Ok(())
    }

    fn pattern_paths<'p>(
        &mut self,
        group: &'p GraphPattern,
        seed: &Trail<'p>,
        owner: Option<ElementId>,
    ) -> Result<Vec<Trail<'p>>> {
        use ast::PatternKind;
        let mut matches = Vec::new();
        let mut conjunction = vec![seed.clone()];
        for path in &group.paths {
            let inputs = match group.kind {
                PatternKind::All => std::mem::take(&mut conjunction),
                _ => vec![seed.clone()],
            };
            for mut input in inputs {
                input.end = if path.start.is_some() { None } else { seed.end };
                if group.kind == PatternKind::None {
                    input.edges.clear();
                }
                let mut found = self.pattern_path(path, input, owner)?;
                if group.kind == PatternKind::None {
                    found = self.filter_trails(group, found, owner)?;
                }
                match group.kind {
                    PatternKind::None if !found.is_empty() => return Ok(Vec::new()),
                    PatternKind::None => (),
                    PatternKind::Any => matches.extend(found),
                    PatternKind::All => conjunction.extend(found),
                }
            }
        }
        Ok(match group.kind {
            PatternKind::All => conjunction,
            PatternKind::Any => matches,
            PatternKind::None => vec![seed.clone()],
        })
    }

    fn pattern_path<'p>(&mut self, path: &'p PatternPath, seed: Trail<'p>, owner: Option<ElementId>) -> Result<Vec<Trail<'p>>> {
        let mut trails = Vec::new();
        if let Some(GraphPatternVertex::Set(members, range)) = &path.start {
            if !path.parts.is_empty() {
                return Err(error(*range, "a matched vertex set has no single end for an edge"));
            }
            let mut assignments = vec![(seed, BTreeSet::new())];
            for member in members {
                let mut next = Vec::new();
                for (trail, chosen) in assignments {
                    for id in self.pattern_candidates(member, &trail, owner)? {
                        if !self.match_vertex(id) || chosen.contains(&id) {
                            continue;
                        }
                        let mut candidate = trail.clone();
                        if self.start_endpoint(id, member, &mut candidate, owner)? {
                            let mut vertices = chosen.clone();
                            vertices.insert(id);
                            next.push((candidate, vertices));
                        }
                    }
                }
                assignments = next;
            }
            let mut seen = BTreeSet::new();
            for (mut trail, set) in assignments {
                if seen.insert(set) {
                    trail.end = None;
                    trails.push(trail);
                }
            }
        } else if let Some(start) = &path.start {
            let candidates = self.pattern_candidates(start, &seed, owner)?;
            for id in candidates {
                let mut trail = seed.clone();
                if seed.end.is_none_or(|end| end == id) && self.start_endpoint(id, start, &mut trail, owner)? {
                    trails.push(trail);
                }
            }
        } else {
            trails.push(seed);
        }
        for part in &path.parts {
            let mut next = Vec::new();
            for trail in trails {
                next.extend(match part {
                    PatternPart::Step(step) => self.pattern_step(step, trail, owner)?,
                    PatternPart::Group(group) => self.pattern_group(group, trail, owner)?,
                });
            }
            trails = next;
        }
        Ok(trails)
    }

    fn pattern_candidates(
        &mut self,
        start: &GraphPatternVertex,
        seed: &Trail<'_>,
        owner: Option<ElementId>,
    ) -> Result<Vec<MatchId>> {
        let c = match start {
            GraphPatternVertex::Constraint(c) => c,
            GraphPatternVertex::Set(_, range) => return Err(error(*range, "a set member must be a vertex")),
            GraphPatternVertex::Reference(expr) => return self.endpoint_references(expr, owner, seed),
        };
        if seed.definitions {
            return Ok(self
                .model
                .definitions
                .iter()
                .enumerate()
                .filter(|(_, def)| !matches!(def, DefinitionElement::Builtin(_) | DefinitionElement::Context))
                .map(|(i, _)| MatchId::Definition(DefinitionId(i)))
                .collect());
        }
        let construct = self.pattern_kinds[&(c.kind_range.source, c.kind_range.start)]
            .description()
            .construct;
        let (count, element): (_, fn(usize) -> ElementId) = match construct {
            Construct::Vertex => (self.model.vertices.len(), |i| ElementId::Vertex(VertexId(i))),
            Construct::Edge => (self.model.edges.len(), |i| ElementId::Edge(EdgeId(i))),
            Construct::Split => (self.model.splits.len(), |i| ElementId::Split(SplitId(i))),
            Construct::Join | Construct::Transition => (self.model.joins.len(), |i| ElementId::Join(JoinId(i))),
        };
        Ok((0..count)
            .map(element)
            .filter(|id| self.visible_from(*id, owner))
            .map(MatchId::Instance)
            .collect())
    }

    fn start_endpoint<'p>(
        &mut self,
        id: MatchId,
        pattern: &'p GraphPatternVertex,
        trail: &mut Trail<'p>,
        owner: Option<ElementId>,
    ) -> Result<bool> {
        if matches!(pattern, GraphPatternVertex::Reference(_)) {
            trail.end = Some(id);
            return Ok(trail.capture(None, id));
        }
        self.pattern_endpoint(id, pattern, trail, owner)
    }

    fn pattern_endpoint<'p>(
        &mut self,
        element: MatchId,
        pattern: &'p GraphPatternVertex,
        trail: &mut Trail<'p>,
        owner: Option<ElementId>,
    ) -> Result<bool> {
        let name = match pattern {
            GraphPatternVertex::Set(_, range) => return Err(error(*range, "a vertex set matches at the start of a path")),
            GraphPatternVertex::Reference(expr) => {
                if !self.endpoint_references(expr, owner, trail)?.contains(&element) {
                    return Ok(false);
                }
                None
            }
            GraphPatternVertex::Constraint(c) => {
                let matches = match element {
                    MatchId::Instance(id) => self.matches_constraint(id, c, owner)?,
                    MatchId::Definition(id) => self.definition_matches(id, c),
                };
                if !matches || !bind_match(&mut trail.names, c.name.as_deref(), element) {
                    return Ok(false);
                }
                c.name.as_deref()
            }
        };
        trail.end = Some(element);
        Ok(trail.capture(name, element))
    }

    fn pattern_step<'p>(
        &mut self,
        step: &'p GraphPatternStep,
        seed: Trail<'p>,
        owner: Option<ElementId>,
    ) -> Result<Vec<Trail<'p>>> {
        let Some(origin) = seed.end else { return Ok(Vec::new()) };
        let mut assignments = vec![(seed, None, None)];
        for (index, header) in step.edges.iter().enumerate() {
            let mut next = Vec::new();
            let unordered = index > 0
                && header.name.is_none()
                && header.count.is_none()
                && header.props.is_none()
                && step.edges[index - 1].name.is_none()
                && step.edges[index - 1].count.is_none()
                && step.edges[index - 1].props.is_none()
                && step.edges[index - 1].kind == header.kind
                && step.edges[index - 1].exact == header.exact;
            for (mut trail, common_end, previous) in assignments {
                if header.count.is_some()
                    && let Some(name) = header.name.as_deref()
                {
                    trail.repeated.insert(name);
                    trail.captures.entry(name).or_default();
                }
                trail.end = Some(origin);
                let (min, max) = bounds(header.count);
                let mut frontier = vec![(trail, None)];
                let mut depth = 0;
                while !frontier.is_empty() {
                    let mut later = Vec::new();
                    for (trail, last) in frontier {
                        if depth >= min && common_end.is_none_or(|end| trail.end == Some(end)) {
                            next.push((trail.clone(), trail.end, last));
                        }
                        if depth < max {
                            for (id, end) in self.matching_edges(step, header, &trail, owner)? {
                                if unordered && previous.is_some_and(|prev| id <= prev) {
                                    continue;
                                }
                                let mut extended = trail.clone();
                                if depth == 0 && header.name.as_deref().is_some_and(|n| trail.names.contains_key(n)) {
                                    continue;
                                }
                                if header.count.is_none()
                                    && let Some(name) = header.name.as_deref()
                                {
                                    extended.names.insert(name, id);
                                }
                                if !extended.capture(header.name.as_deref(), id) {
                                    continue;
                                }
                                extended.edges.insert(id);
                                extended.elements.push(end);
                                extended.end = Some(end);
                                later.push((extended, Some(id)));
                            }
                        }
                    }
                    frontier = later;
                    depth += 1;
                }
            }
            assignments = next;
        }
        let mut found = Vec::new();
        for (mut trail, target, _) in assignments {
            if let Some(vertex) = target
                && self.pattern_endpoint(vertex, &step.target, &mut trail, owner)?
            {
                found.push(trail);
            }
        }
        Ok(found)
    }

    fn matching_edges(
        &mut self,
        step: &GraphPatternStep,
        header: &GraphPatternConstraint,
        trail: &Trail<'_>,
        owner: Option<ElementId>,
    ) -> Result<Vec<(MatchId, MatchId)>> {
        let mut found = Vec::new();
        if trail.definitions {
            for (i, def) in self.model.definitions.iter().enumerate() {
                let DefinitionElement::Relationship { source, target, .. } = def else {
                    continue;
                };
                let id = DefinitionId(i);
                if step.direction != Direction::Directed
                    || trail.edges.contains(&MatchId::Definition(id))
                    || !self.definition_matches(id, header)
                {
                    continue;
                }
                let (near, far) = if step.backward { (target, source) } else { (source, target) };
                if trail.end == Some(MatchId::Definition(*near)) {
                    found.push((MatchId::Definition(id), MatchId::Definition(*far)));
                }
            }
            return Ok(found);
        }
        let Some(MatchId::Instance(origin)) = trail.end else {
            return Ok(found);
        };
        for i in 0..self.model.edges.len() {
            let edge = &self.model.edges[i];
            let id = EdgeId(i);
            if edge.direction != step.direction
                || !(self.visible_from(ElementId::Edge(id), owner) || self.visible_from(ElementId::Edge(id), Some(origin)))
                || !self.pattern_kind_matches(&edge.def, header)
                || trail.edges.contains(&MatchId::Instance(ElementId::Edge(id)))
            {
                continue;
            }
            let raw = &self.raw_edges[i];
            let anchor = if step.backward { &raw.target } else { &raw.source }.clone();
            let left = MatchId::Instance(self.endpoint(&anchor)?);
            if Some(left) != trail.end && step.direction != Direction::Undirected {
                continue;
            }
            self.resolve_edge(id)?;
            let edge = &self.model.edges[i];
            let right = MatchId::Instance(if step.backward { edge.source } else { edge.target });
            let target = if Some(left) == trail.end {
                right
            } else if Some(right) == trail.end {
                left
            } else {
                continue;
            };
            if self.matches_constraint(ElementId::Edge(id), header, owner)? {
                found.push((MatchId::Instance(ElementId::Edge(id)), target));
            }
        }
        Ok(found)
    }

    fn matched_elements(&mut self, expr: &ast::Expr, owner: Option<ElementId>) -> Result<Vec<ElementId>> {
        if let ast::ExprKind::PatternRef(pattern) = &expr.kind {
            return self
                .pattern_ids(pattern, owner)?
                .into_iter()
                .map(|id| id.instance(pattern.range))
                .collect();
        }
        let cursor = self.cursor(expr, owner)?;
        if let Cursor::Family(key, prefix) = cursor {
            return Ok(self.families[&key].elements(&prefix));
        }
        self.element(cursor, expr.range).map(|element| vec![element])
    }

    fn resolve_set(&mut self, id: VertexId) -> Result<Vec<VertexId>> {
        let Some(anchors) = self.sets.remove(&id) else {
            return Ok(self.model.vertices[id.0].members.vertices.clone());
        };
        let mut vertices = Vec::new();
        let mut seen = HashSet::new();
        for anchor in anchors {
            let elements = if let Anchor::Reference(expr, owner, variables) = &anchor {
                let cursor = self.cursor_in(expr, *owner, variables)?;
                match cursor {
                    Cursor::Family(key, prefix) => self.families[&key].elements(&prefix),
                    other => vec![self.element(other, expr.range)?],
                }
            } else {
                vec![self.endpoint(&anchor)?]
            };
            for element in elements {
                let Some(member) = element.vertex() else {
                    return Err(error(self.model.vertices[id.0].range, "a set selects vertices"));
                };
                if !seen.insert(member) {
                    return Err(error(self.model.vertices[id.0].range, "duplicate vertex set member"));
                }
                vertices.push(member);
            }
        }
        if vertices.is_empty() {
            return Err(error(
                self.model.vertices[id.0].range,
                "a vertex set requires at least one member",
            ));
        }
        self.model.vertices[id.0].members.vertices = vertices.clone();
        Ok(vertices)
    }

    fn hyperedge_members(&mut self, id: EdgeId, accessor: &str, range: SrcRange) -> Result<Cursor> {
        self.resolve_edge(id)?;
        let edge = &self.model.edges[id.0];
        let (source, target, direction) = (edge.source, edge.target, edge.direction);
        if !self.model.is_hyperedge(id) {
            return Err(error(range, "this accessor requires a hyperedge"));
        }
        let ends = match (direction, accessor) {
            (Direction::Directed, "tail") => vec![source],
            (Direction::Directed, "head") => vec![target],
            (Direction::Undirected, "vertices") => vec![source, target],
            _ => return Err(error(range, "hyperedge accessor does not match its direction")),
        };
        let mut found = Vec::new();
        for end in ends {
            let Some(vertex) = end.vertex() else {
                return Err(error(range, "a hyperedge connects vertices"));
            };
            let members = if self.model.vertices[vertex.0].def.derives(kinds::Set) {
                self.resolve_set(vertex)?
            } else {
                vec![vertex]
            };
            for member in members {
                if !found.contains(&member) {
                    found.push(member);
                }
            }
        }
        let elem = found
            .into_iter()
            .map(|id| ArrayElem::Item(self.graph_value(id.into(), range).value))
            .collect();
        Ok(Cursor::Value(self.reference_value(Value::Array(Array { elem }))))
    }

    fn lower_memberships(&mut self) {
        for (id, references) in std::mem::take(&mut self.memberships) {
            let owner = ElementId::Vertex(id);
            if self.model.vertices[id.0].def.selection().is_none() {
                if !self.unchecked.contains(&owner) {
                    self.errors
                        .extend(error(references[0].range, "only a subgraph can select members"));
                }
                continue;
            }
            let mut members = Members::default();
            let mut seen = HashSet::new();
            for reference in references {
                let range = reference.range;
                match self.matched_elements(&reference, Some(owner)) {
                    Ok(found) => {
                        for member in found {
                            if !seen.insert(member) {
                                self.errors.extend(error(range, "duplicate subgraph member"));
                                continue;
                            }
                            match member {
                                ElementId::Vertex(member) => members.vertices.push(member),
                                ElementId::Edge(member) => members.edges.push(member),
                                _ => self.errors.extend(error(range, "a subgraph selects vertices and edges")),
                            }
                        }
                    }
                    Err(errors) => self.errors.extend(errors),
                }
            }
            self.model.vertices[id.0].members = members;
        }
    }

    fn lower_ports(&mut self) {
        use ast::PortDirection::{Give, Relay, Take};
        struct PortPair {
            source: VertexId,
            target: VertexId,
            arrivals: Vec<EdgeId>,
            give: String,
            take: String,
            header: Option<ast::GraphHeader>,
            reference: Option<ast::Expr>,
            range: SrcRange,
        }
        let mut ports = BTreeMap::new();
        for index in 0..self.model.vertices.len() {
            let vertex = VertexId(index);
            for attr in self.fields.get(&(ElementId::Vertex(vertex), false)).into_iter().flatten() {
                if let ast::ExprKind::Port(port) = &attr.value.kind {
                    ports.insert((vertex, attr.key.clone()), ((**port).clone(), attr.value.range));
                }
            }
        }
        let mut wires = Vec::new();
        for ((target, take), (port, range)) in &ports {
            let (Take(inputs) | Relay(inputs)) = &port.direction else {
                continue;
            };
            let mut routes = HashSet::new();
            if !self.model.vertices[target.0].def.accepts(Flow::Data) {
                self.errors.extend(error(*range, "this vertex kind does not accept data"));
                continue;
            }
            for source in inputs {
                let sources = match self.port_sources(*target, source, *range) {
                    Ok(sources) => sources,
                    Err(errors) => {
                        self.errors.extend(errors);
                        continue;
                    }
                };
                for (giver, mut arrivals) in sources {
                    if inputs.len() > 1 && arrivals.is_empty() {
                        self.errors
                            .extend(error(*range, "each alternative input needs a control arrival from its giver"));
                        continue;
                    }
                    if source.vertex.is_some() && inputs.len() == 1 {
                        arrivals.clear();
                    }
                    let Some((from, _)) = ports
                        .get(&(giver, source.field.clone()))
                        .filter(|(port, _)| matches!(port.direction, Give(_) | Relay(_)))
                    else {
                        self.errors.extend(error(
                            *range,
                            format!("the upstream vertex must give the field `{}`", source.field),
                        ));
                        continue;
                    };
                    if !routes.insert(giver) {
                        self.errors
                            .extend(error(*range, "an arrival selects more than one input on this port"));
                        continue;
                    }
                    // A relay's header belongs to the wire it receives.
                    let giving_header = if matches!(from.direction, Give(_)) {
                        from.header.as_ref()
                    } else {
                        None
                    };
                    let mut header = port.header.clone().or_else(|| giving_header.cloned());
                    if let (Some(give), Some(take)) = (giving_header, &mut header)
                        && port.header.is_some()
                    {
                        if give.kind != take.kind || matches!((&give.name, &take.name), (Some(a), Some(b)) if a != b) {
                            self.errors
                                .extend(error(*range, "the giving and receiving headers must describe the same wire"));
                            continue;
                        }
                        if take.name.is_none() {
                            take.name.clone_from(&give.name);
                            take.name_range = give.name_range;
                        }
                        if let Some(props) = &give.props {
                            take.props.get_or_insert_with(Vec::new).extend(props.clone());
                        }
                    }
                    wires.push(PortPair {
                        source: giver,
                        target: *target,
                        arrivals,
                        give: source.field.clone(),
                        take: take.clone(),
                        reference: source.wire.clone(),
                        header,
                        range: *range,
                    });
                }
            }
            if inputs.len() > 1 {
                let predecessor = ast::PortSource {
                    vertex: None,
                    field: take.clone(),
                    wire: None,
                };
                match self.port_sources(*target, &predecessor, *range) {
                    Ok(sources) if sources.keys().any(|key| !routes.contains(key)) => self
                        .errors
                        .extend(error(*range, "each possible control arrival must supply this port")),
                    Err(errors) => self.errors.extend(errors),
                    _ => {}
                }
            }
        }
        let mut pairs = BTreeMap::new();
        for pair in &wires {
            *pairs.entry((pair.source, pair.target)).or_insert(0usize) += 1;
        }
        // Named takes claim their edge first, so inference is independent of field order.
        wires.sort_by_key(|wire| {
            (
                wire.header.as_ref().and_then(|header| header.name.as_ref()).is_none(),
                wire.reference.is_none(),
            )
        });
        let written = self.model.edges.len();
        let mut claimed = HashSet::new();
        let mut bindings = Vec::new();
        for PortPair {
            source,
            target,
            arrivals,
            give,
            take,
            header,
            reference,
            range,
        } in wires
        {
            let configured = header.is_some();
            let header = header.unwrap_or_else(|| ast::GraphHeader {
                indices: Vec::new(),
                name: None,
                name_range: None,
                kind: "data".to_owned(),
                kind_range: range,
                props: None,
                body: None,
                range,
            });
            let range = reference.as_ref().map_or(range, |reference| reference.range);
            // Register a named port edge before resolving a reference to that same edge.
            let owner = ElementId::Vertex(target);
            let mut named = header.name.as_ref().and_then(|name| self.model.lookup(name, Some(owner)));
            let mut created = None;
            if header.name.is_some() && named.is_none() {
                match self.create_port_edge(&header, source, target) {
                    Ok(id) => {
                        created = Some(id);
                        named = Some(ElementId::Edge(id));
                    }
                    Err(errors) => {
                        self.errors.extend(errors);
                        continue;
                    }
                }
            }
            let selected = match reference.as_ref().map(|expr| self.wire_reference(expr, owner)).transpose() {
                Ok(edge) => edge.map(ElementId::Edge),
                Err(errors) => {
                    self.errors.extend(errors);
                    continue;
                }
            };
            let matching = |edge: &Edge| {
                edge.source == ElementId::Vertex(source)
                    && edge.target == ElementId::Vertex(target)
                    && edge.def.data().is_some()
            };
            let candidates: Vec<_> = self.model.edges[..written]
                .iter()
                .enumerate()
                .filter(|(index, edge)| {
                    matching(edge)
                        && !claimed.contains(&EdgeId(*index))
                        && edge.wire.as_ref().is_none_or(|w| {
                            self.model.bindings[w.give.0].path == [give.as_str()]
                                && self.model.bindings[w.take.0].path == [take.as_str()]
                        })
                })
                .map(|(index, _)| EdgeId(index))
                .collect();
            if selected.is_some() && named.is_some() && selected != named {
                self.errors.extend(error(range, "the input and header name different wires"));
                continue;
            }
            let existing = if let Some(element) = selected.or(named) {
                match element {
                    ElementId::Edge(id) if created == Some(id) || candidates.contains(&id) => Some(id),
                    _ => {
                        self.errors.extend(error(
                            range,
                            "this wire name already belongs to a different pair of endpoints",
                        ));
                        continue;
                    }
                }
            } else {
                match candidates.as_slice() {
                    [] => None,
                    [edge] if self.model.edges[edge.0].wire.is_some() || pairs[&(source, target)] == 1 => Some(*edge),
                    _ => {
                        self.errors.extend(error(
                            range,
                            "name the written data edge on the take to identify its port pair",
                        ));
                        continue;
                    }
                }
            };
            let id = match existing {
                Some(id) => {
                    if configured && self.model.edges[id.0].kind != header.kind {
                        self.errors
                            .extend(error(range, "the wire header must agree with the written edge kind"));
                        continue;
                    }
                    if created.is_none()
                        && self.model.edges[id.0].wire.is_none()
                        && let Some(props) = header.props
                    {
                        let owner = ElementId::Edge(id);
                        let mut fields = self.fields.get(&(owner, true)).cloned().unwrap_or_default();
                        fields.extend(props);
                        self.fields(owner, true, &fields);
                    }
                    id
                }
                None => match self.create_port_edge(&header, source, target) {
                    Ok(id) => id,
                    Err(errors) => {
                        self.errors.extend(errors);
                        continue;
                    }
                },
            };
            claimed.insert(id);
            bindings.push((id, source, give, target, take, arrivals, range));
        }
        for (id, source, give, target, take, arrivals, range) in bindings {
            let slot = |vertex, field| Slot {
                owner: ElementId::Vertex(vertex),
                property: false,
                path: vec![field],
            };
            let pair = both(
                self.binding(slot(source, give), range),
                self.binding(slot(target, take), range),
            );
            match pair {
                Ok((give, take)) => {
                    let value = self.reference_value(Value::BindingRef(give, range));
                    if let Err(errors) = expr::schema_type(value, self.model.bindings[take.0].ty, range) {
                        self.errors.extend(errors);
                    }
                    self.model.edges[id.0].wire = Some(Wire { give, take, arrivals });
                }
                Err(errors) => self.errors.extend(errors),
            }
        }
    }

    fn create_port_edge(&mut self, header: &ast::GraphHeader, source: VertexId, target: VertexId) -> Result<EdgeId> {
        let home = self.model.containers.get(&ElementId::Vertex(target)).copied();
        self.container = home.filter(|id| self.model.containers.get(&ElementId::Vertex(source)) == Some(id));
        let id = self.connect(
            std::slice::from_ref(header),
            Anchor::Vertex(source),
            Anchor::Vertex(target),
            Direction::Directed,
            None,
        )[0];
        self.container = None;
        self.resolve_edge(id)?;
        if self.model.edges[id.0].def.data().is_none() {
            return Err(error(header.kind_range, "a wire requires a data edge kind"));
        }
        Ok(id)
    }

    fn wire_reference(&mut self, reference: &ast::Expr, owner: ElementId) -> Result<EdgeId> {
        let cursor = self.cursor(reference, Some(owner))?;
        match self.element(cursor, reference.range)? {
            ElementId::Edge(id) if self.model.edges[id.0].def.data().is_some() => Ok(id),
            _ => Err(error(reference.range, "a wire requires a data edge")),
        }
    }

    fn port_sources(
        &mut self,
        target: VertexId,
        source: &ast::PortSource,
        range: SrcRange,
    ) -> Result<BTreeMap<VertexId, Vec<EdgeId>>> {
        let explicit = if let Some(vertex) = &source.vertex {
            let cursor = self.cursor(vertex, Some(ElementId::Vertex(target)))?;
            Some(
                self.element(cursor, vertex.range)?
                    .vertex()
                    .ok_or_else(|| error(vertex.range, "a giving field belongs to a vertex"))?,
            )
        } else {
            None
        };
        let mut sources = BTreeMap::<_, Vec<_>>::new();
        for (index, edge) in self.model.edges.iter().enumerate() {
            if edge.target == ElementId::Vertex(target) && edge.def.control().is_some() && self.edge_state[index] == RESOLVED {
                let Some(giver) = edge.source.vertex() else { continue };
                if explicit.is_none_or(|vertex| vertex == giver) {
                    sources.entry(giver).or_default().push(EdgeId(index));
                }
            }
        }
        for join in self
            .model
            .joins
            .iter()
            .filter(|join| join.target == ElementId::Vertex(target))
        {
            if explicit.is_none()
                && !matches!(
                    join.enabling(&self.model).rule,
                    crate::walking::Enabling::Each | crate::walking::Enabling::First
                )
            {
                return Err(error(
                    range,
                    "a combining join has several arrivals, take a field by explicit vertex reference",
                ));
            }
            for input in &join.inputs {
                let edge = &self.model.edges[input.0];
                let Some(giver) = edge.source.vertex() else { continue };
                if explicit.is_none_or(|vertex| vertex == giver) {
                    sources.entry(giver).or_default().push(*input);
                }
            }
        }
        if sources.is_empty() {
            if let Some(giver) = explicit {
                sources.insert(giver, Vec::new());
            } else {
                return Err(error(range, "a take by name needs a giving vertex one control hop upstream"));
            }
        }
        Ok(sources)
    }

    fn lower_fields(&mut self) {
        let owners: Vec<_> = (0..self.model.vertices.len())
            .map(|i| ElementId::Vertex(VertexId(i)))
            .chain((0..self.model.edges.len()).map(|i| ElementId::Edge(EdgeId(i))))
            .chain((0..self.model.splits.len()).map(|i| ElementId::Split(SplitId(i))))
            .chain((0..self.model.joins.len()).map(|i| ElementId::Join(JoinId(i))))
            .collect();
        for owner in owners {
            for property in [true, false] {
                let mut ids = Vec::new();
                for field in self.fields.get(&(owner, property)).cloned().unwrap_or_default() {
                    match self.binding(
                        Slot {
                            owner,
                            property,
                            path: vec![field.key],
                        },
                        field.range,
                    ) {
                        Ok(id) => ids.push(id),
                        Err(diags) => {
                            self.errors.extend(diags);
                            self.unchecked.insert(owner);
                        }
                    }
                }
                match owner {
                    ElementId::Vertex(id) => {
                        if property {
                            self.model.vertices[id.0].props = ids
                        } else {
                            self.model.vertices[id.0].fields = ids
                        }
                    }
                    ElementId::Edge(id) if property => self.model.edges[id.0].props = ids,
                    ElementId::Edge(id) => self.model.edges[id.0].fields = ids,
                    ElementId::Split(id) if property => self.model.splits[id.0].props = ids,
                    ElementId::Join(id) if property => self.model.joins[id.0].props = ids,
                    _ => {}
                }
            }
            // each element supplies the context values its kind provides, lowered as if written on it
            let supplied: Vec<_> = (self.kind_schema(owner).into_iter())
                .flat_map(|kind| &kind.provides)
                .filter_map(|key| key.value.map(|at| (key.name.clone(), key.ty, at)))
                .collect();
            for (key, ty, at) in supplied {
                let Some(value) = self.values.get(&(at.source, at.start, at.end)).cloned() else {
                    continue;
                };
                self.supplied.insert((owner, key.clone()), value);
                let slot = Slot {
                    owner,
                    property: false,
                    path: vec![CONTEXT_VALUE.to_owned(), key.clone()],
                };
                let binding = self.binding(slot, at).and_then(|id| {
                    expr::schema_type(self.reference_value(self.model.bindings[id.0].value.clone()), ty, at)?;
                    Ok(id)
                });
                match binding {
                    Ok(binding) => self.model.context_values.push(ContextValue { owner, key, binding }),
                    Err(diags) => {
                        self.errors.extend(diags);
                        self.unchecked.insert(owner);
                    }
                }
            }
        }
    }

    fn reference_value(&self, value: Value) -> ReferenceValue {
        let mut pending = expr::dependencies(&value);
        let mut seen = HashSet::new();
        let mut bindings = Vec::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let binding = &self.model.bindings[id.0];
            let definition = if self.input_role(binding.owner, binding.property, &binding.path)
                || self.output_role(binding.owner, binding.property, &binding.path)
            {
                Value::Input {
                    binding: id,
                    ty: binding.ty,
                }
            } else {
                binding.value.clone()
            };
            pending.extend(expr::dependencies(&definition));
            let object = !binding.property
                && self
                    .model
                    .kind_of(binding.owner)
                    .detail::<crate::ObjectComparison>()
                    .is_some_and(|field| binding.path == [field.0]);
            bindings.push((id, definition, binding.ty, object));
        }
        ReferenceValue { value, bindings }
    }

    // the context keys an element's kind provides (true) or requires (false)
    fn declared_context(&self, owner: ElementId, provides: bool) -> Vec<String> {
        let kind = self.model.kind_of(owner);
        let description = kind.description();
        let keys = if provides {
            &description.provides
        } else {
            &description.requires
        };
        keys.iter().map(|key| key.name.clone()).collect()
    }

    // a read names a key its element's kind requires, or one a provider upstream supplies
    fn check_context(&mut self) {
        let model = &self.model;
        type Keys = BTreeMap<String, BTreeSet<ElementId>>;
        // a nearer provider replaces whatever the path carried for the same key
        let provide = |keys: &mut Keys, element: ElementId| {
            for key in self.declared_context(element, true) {
                keys.insert(key, BTreeSet::from([element]));
            }
        };
        // keys that reach each vertex from upstream, with the nearest supplier on every path
        let mut reach: BTreeMap<ElementId, Keys> = BTreeMap::new();
        let leaving = |reach: &BTreeMap<ElementId, Keys>, element: ElementId| {
            let mut keys = reach.get(&element).cloned().unwrap_or_default();
            provide(&mut keys, element);
            keys
        };
        // what an edge sees at its source
        let seen = |reach: &BTreeMap<ElementId, Keys>, index: usize| {
            let edge = &model.edges[index];
            let mut keys = leaving(reach, edge.source);
            if let Some(arrivals) = reach.get(&ElementId::Edge(EdgeId(index))) {
                for (key, suppliers) in arrivals {
                    keys.entry(key.clone()).or_default().extend(suppliers);
                }
            }
            if let Some(split) = edge.split {
                provide(&mut keys, ElementId::Split(split));
            }
            keys
        };
        // what an edge hands on, which is also what a join receives from it
        let carried = |reach: &BTreeMap<ElementId, Keys>, index: usize| {
            let mut keys = seen(reach, index);
            provide(&mut keys, ElementId::Edge(EdgeId(index)));
            keys
        };
        loop {
            let mut arriving: Vec<(ElementId, Keys)> = Vec::new();
            for (index, edge) in model.edges.iter().enumerate() {
                // keys that reach a vertex travel along edges of the control flow graph only
                let mut keys = if model.kind_of(ElementId::Edge(EdgeId(index))).control().is_some() {
                    seen(&reach, index)
                } else {
                    reach.get(&ElementId::Edge(EdgeId(index))).cloned().unwrap_or_default()
                };
                // a split's keys reach each branch destination
                if let Some(split) = edge.split {
                    if edge.source == model.splits[split.0].source {
                        provide(&mut keys, ElementId::Split(split));
                    } else {
                        let mut branch = Keys::new();
                        provide(&mut branch, ElementId::Split(split));
                        arriving.push((edge.source, branch));
                    }
                }
                // an edge kind's keys reach its target
                provide(&mut keys, ElementId::Edge(EdgeId(index)));
                if let ElementId::Connection(first, last) = edge.target {
                    for facet in first.0..=last.0 {
                        arriving.push((ElementId::Edge(EdgeId(facet)), keys.clone()));
                    }
                } else {
                    arriving.push((edge.target, keys));
                }
            }
            for (index, join) in model.joins.iter().enumerate() {
                let mut keys = Keys::new();
                for input in &join.inputs {
                    for (key, suppliers) in carried(&reach, input.0) {
                        keys.entry(key).or_default().extend(suppliers);
                    }
                }
                provide(&mut keys, ElementId::Join(JoinId(index)));
                if matches!(join.target, ElementId::Split(_)) {
                    arriving.push((ElementId::Join(join.id), keys.clone()));
                }
                arriving.push((join.target, keys));
            }
            let mut changed = false;
            for (vertex, keys) in arriving {
                for (key, suppliers) in keys {
                    let known = reach.entry(vertex).or_default().entry(key).or_default();
                    for supplier in suppliers {
                        changed |= known.insert(supplier);
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut errors = Vec::new();
        for (owner, path, range) in &self.context_reads {
            let Some(key) = path.first() else { continue };
            let mut available: BTreeSet<String> = self.declared_context(*owner, false).into_iter().collect();
            // the actions taken so far are defined by the language for a composition and everything inside one
            let mut around = match *owner {
                ElementId::Vertex(vertex) => Some(vertex),
                other => model.containers.get(&other).copied(),
            };
            while let Some(vertex) = around {
                if model.composes(vertex) {
                    available.insert("actions".to_owned());
                    break;
                }
                around = model.containers.get(&ElementId::Vertex(vertex)).copied();
            }
            match *owner {
                ElementId::Vertex(vertex) => {
                    available.extend(
                        reach
                            .get(&ElementId::Vertex(vertex))
                            .into_iter()
                            .flat_map(|keys| keys.keys().cloned()),
                    );
                    // history is defined by the language for every vertex and is keyed by vertex name
                    available.insert("history".to_owned());
                    if key == "history" {
                        let vertices = || {
                            (model.names.iter())
                                .filter(|(_, element)| matches!(element, ElementId::Vertex(_)))
                                .map(|(name, _)| name.as_str())
                        };
                        if let Some(name) = path.get(1)
                            && model
                                .lookup(name, Some(ElementId::Vertex(vertex)))
                                .and_then(ElementId::vertex)
                                .is_none()
                        {
                            errors.extend(error(
                                *range,
                                format!("unknown history vertex `{name}`{}", suggestion(name, vertices())),
                            ));
                        }
                        continue;
                    }
                }
                ElementId::Connection(_, _) => {}
                ElementId::Edge(edge) => available.extend(seen(&reach, edge.0).into_keys()),
                ElementId::Split(split) => available.extend(leaving(&reach, model.splits[split.0].source).into_keys()),
                ElementId::Join(join) => {
                    for input in &model.joins[join.0].inputs {
                        available.extend(carried(&reach, input.0).into_keys());
                    }
                }
            }
            if available.contains(key) {
                continue;
            }
            let listed = if available.is_empty() {
                "none are available".to_owned()
            } else {
                format!("available: {}", available.iter().cloned().collect::<Vec<_>>().join(", "))
            };
            errors.extend(error(
                *range,
                format!(
                    "context key `{key}` is not available here{} ({listed})",
                    suggestion(key, available.iter().map(String::as_str))
                ),
            ));
        }
        self.errors.extend(errors);
        self.model.context_reads = (self.context_reads.iter())
            .map(|(owner, path, range)| ContextRead {
                owner: *owner,
                path: path.clone(),
                range: *range,
            })
            .collect();
        self.model.context = (0..self.model.vertices.len())
            .map(|index| reach.remove(&ElementId::Vertex(VertexId(index))).unwrap_or_default())
            .map(|keys| {
                keys.into_iter()
                    .map(|(key, suppliers)| ContextSupply {
                        key,
                        suppliers: suppliers.into_iter().collect(),
                    })
                    .collect()
            })
            .collect();
        // a required key that states a default reads as the default where nothing supplies the key
        let mut settled = Vec::new();
        for (index, vertex) in self.model.vertices.iter().enumerate() {
            let Some(kind) = self.model.kind_names.get(&vertex.kind) else {
                continue;
            };
            for required in &self.model.kinds[kind.0].requires {
                let supplied = self.model.context[index].iter().any(|supply| supply.key == required.name);
                if let (false, Some(default)) = (supplied, &required.default) {
                    settled.push((VertexId(index), required.name.clone(), default.clone()));
                }
            }
        }
        for (vertex, key, default) in settled {
            let owner = ElementId::Vertex(vertex);
            let bindings: Vec<_> = (self.model.vertices[vertex.0].props.iter())
                .chain(&self.model.vertices[vertex.0].fields)
                .copied()
                .collect();
            for binding in bindings {
                absent(&mut self.model.bindings[binding.0].value, owner, &key, &default);
            }
            (self.model.context_reads).retain(|read| read.owner != owner || read.path.first() != Some(&key));
        }
    }
}

// reads a context key nothing supplies as its default, and takes the arm a test of it for null selects
fn absent(value: &mut Value, owner: ElementId, key: &str, default: &Value) {
    let reads = |value: &Value| matches!(value, Value::Context { owner: of, path } if *of == owner && path.len() == 1 && path[0] == key);
    match value {
        Value::Cond { cond, then, otherwise } => {
            let tested = match &**cond {
                Value::Binary { op, lhs, rhs, .. } if matches!(op, crate::model::BinOp::Eq | crate::model::BinOp::Ne) => {
                    let null = |value: &Value| matches!(value, Value::Null);
                    ((reads(lhs) && null(rhs)) || (null(lhs) && reads(rhs))).then_some(*op)
                }
                _ => None,
            };
            match tested {
                Some(op) if matches!(default, Value::Null) => {
                    let mut taken = if op == crate::model::BinOp::Eq {
                        (**then).clone()
                    } else {
                        (**otherwise).clone()
                    };
                    absent(&mut taken, owner, key, default);
                    *value = taken;
                }
                _ => {
                    for part in [cond, then, otherwise] {
                        absent(part, owner, key, default);
                    }
                }
            }
        }
        Value::Binary { lhs, rhs, .. } => {
            absent(lhs, owner, key, default);
            absent(rhs, owner, key, default);
        }
        Value::Unary { operand, .. } => absent(operand, owner, key, default),
        _ if reads(value) => *value = default.clone(),
        _ => {}
    }
}

fn reserved_name(name: &str) -> bool {
    reserved_for(name).is_some()
}

/// What a reserved name already reads, which says why a declaration cannot take it.
fn reserved_for(name: &str) -> Option<&'static str> {
    Some(match name {
        "self" => "the element an expression is written on",
        "source" => "the vertex a directed edge leaves",
        "target" => "the vertex a directed edge enters",
        "left" => "the vertex an undirected edge is written after",
        "right" => "the vertex an undirected edge is written before",
        "context" => "what the surroundings supply",
        "true" | "false" | "null" => "a literal",
        _ => return None,
    })
}

fn reserved_error(name: &str, reads: &str) -> String {
    format!("reserved graph name `{name}`, which reads {reads}, so give this another name")
}

fn builtin_construct(name: &str) -> Option<Construct> {
    (kinds::all().iter())
        .find(|kind| kind.name() == name)
        .map(|kind| kind.description().construct)
}

fn schema_entries(expr: &ast::Expr) -> Result<Vec<ast::Attr>> {
    let ast::ExprKind::Object(items) = &expr.kind else {
        return Err(error(expr.range, "schema descriptors must be objects"));
    };
    let mut seen = HashSet::new();
    let mut fields = Vec::new();
    for item in items {
        let ast::ObjectItem::Attr(field) = item else {
            return Err(error(expr.range, "schema spreads are not supported"));
        };
        if !seen.insert(&field.key) {
            return Err(error(field.range, "duplicate schema key"));
        }
        fields.push(field.clone());
    }
    Ok(fields)
}

fn schema_string(expr: &ast::Expr) -> Result<String> {
    match &expr.kind {
        ast::ExprKind::Str(value) => Ok(value.clone()),
        _ => Err(error(expr.range, "expected a literal schema string")),
    }
}

fn type_named(name: &str) -> Option<FieldType> {
    Some(match name {
        "any" => FieldType::Any,
        "string" => FieldType::String,
        "number" => FieldType::Number,
        "boolean" => FieldType::Boolean,
        "array" => FieldType::Array,
        "object" => FieldType::Object,
        _ => return None,
    })
}

fn schema_type(descriptor: &ast::Attr) -> Result<FieldType> {
    let name = schema_string(&descriptor.value)?;
    type_named(&name).ok_or_else(|| {
        let known = ["any", "string", "number", "boolean", "array", "object"];
        let hint = match name.as_str() {
            "integer" | "int" | "float" => ", did you mean `number`?".to_owned(),
            "bool" => ", did you mean `boolean`?".to_owned(),
            "list" => ", did you mean `array`?".to_owned(),
            "dict" | "map" => ", did you mean `object`?".to_owned(),
            _ => suggestion(&name, known.into_iter()),
        };
        let listed = if hint.is_empty() {
            ", write any, string, number, boolean, array or object"
        } else {
            ""
        };
        error(
            descriptor.value.range,
            format!("unknown schema value type `{name}`{hint}{listed}"),
        )
    })
}

// the keys listed on one provides or requires relationship
fn context_keys(relationship: &Relationship, inherited: &mut Vec<FieldSchema>) -> Result<()> {
    let provides = matches!(relationship.relation, Relation::Provides);
    let mut seen = HashSet::new();
    let mut errors = Vec::new();
    for attr in &relationship.keys {
        if !seen.insert(&attr.key) {
            errors.extend(error(key_range(attr), "duplicate context key"));
        } else if attr.key == "history" {
            errors.extend(error(key_range(attr), "context.history is defined by the language"));
        } else if let Err(diags) = context_key(attr, inherited, provides) {
            errors.extend(diags);
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

// a required key takes a type and may take a default, a provided key takes a type and may take the value it supplies
fn context_key(attr: &ast::Attr, inherited: &mut Vec<FieldSchema>, provides: bool) -> Result<()> {
    let position = inherited.iter().position(|entry| entry.name == attr.key);
    let previous = position.map(|position| inherited[position].ty);
    let mut ty = previous.unwrap_or(FieldType::Any);
    let mut value = position.and_then(|position| inherited[position].value);
    let mut default = position.and_then(|position| inherited[position].default.clone());
    for descriptor in schema_entries(&attr.value)? {
        match descriptor.key.as_str() {
            "type" => ty = schema_type(&descriptor)?,
            "value" if provides => value = Some(descriptor.range),
            // what the key reads as where nothing supplies it
            "default" if !provides => {
                let range = descriptor.range;
                let stated = expr::lower(descriptor.value, &[], &mut |expr| {
                    Err(error(expr.range, "schema defaults cannot reference instances"))
                })?;
                if !expr::constant(&stated) {
                    return Err(error(range, "schema defaults must be constant"));
                }
                default = Some(stated);
            }
            "value" => {
                return Err(error(
                    descriptor.range,
                    "a required context key is supplied from outside the graph and takes no value",
                ));
            }
            _ => {
                return Err(error(
                    descriptor.range,
                    format!(
                        "unknown context descriptor `{}`, a {}",
                        descriptor.key,
                        if provides {
                            "provided context key takes type and value"
                        } else {
                            "required context key takes type and default"
                        }
                    ),
                ));
            }
        }
    }
    if previous.is_some_and(|previous| previous != FieldType::Any && previous != ty) {
        return Err(error(attr.range, "a context key cannot change its inherited type"));
    }
    let schema = FieldSchema {
        name: attr.key.clone(),
        ty,
        required: false,
        default,
        role: None,
        value,
        range: attr.range,
    };
    match position {
        Some(position) => inherited[position] = schema,
        None => inherited.push(schema),
    }
    Ok(())
}

// the keys of an object literal, when it has no spread
fn literal_keys(expr: &ast::Expr) -> Option<Vec<&ast::Attr>> {
    let ast::ExprKind::Object(items) = &expr.kind else {
        return None;
    };
    (items.iter())
        .map(|item| match item {
            ast::ObjectItem::Attr(attr) => Some(attr),
            ast::ObjectItem::Spread(_) => None,
        })
        .collect()
}

// what an instance or an extension wrote over what a kind computes: the kind's keys in their order, each
// replaced by the written one when there is one, then the keys only the writer has. Also the keys left to the kind
fn merged(computed: &ast::Expr, written: &ast::Expr) -> Option<(Vec<ast::ObjectItem>, HashSet<String>)> {
    let (computed, written) = (literal_keys(computed)?, literal_keys(written)?);
    let mut kept = HashSet::new();
    let mut items = Vec::new();
    for attr in &computed {
        let replaced = written.iter().find(|field| field.key == attr.key);
        if replaced.is_none() {
            kept.insert(attr.key.clone());
        }
        items.push(ast::ObjectItem::Attr((*replaced.unwrap_or(attr)).clone()));
    }
    for attr in written {
        if !computed.iter().any(|field| field.key == attr.key) {
            items.push(ast::ObjectItem::Attr(attr.clone()));
        }
    }
    Some((items, kept))
}

// descriptors written directly in a definition's header braces or body
fn schema_attrs(
    attrs: &[ast::Attr],
    inherited: &mut Vec<FieldSchema>,
    content: bool,
    over: &mut Vec<(SrcRange, SrcRange)>,
) -> Result<()> {
    let mut seen = HashSet::new();
    let mut errors = Vec::new();
    for attr in attrs {
        if !seen.insert(&attr.key) {
            errors.extend(error(attr.range, "duplicate schema key"));
        } else if let Err(diags) = schema_field(attr.clone(), inherited, content, over) {
            errors.extend(diags);
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

// an entry replacing an inherited one may only restrict it
fn narrows(previous: &FieldSchema, schema: &FieldSchema, range: SrcRange) -> Result<()> {
    if previous.ty != FieldType::Any && schema.ty != previous.ty {
        return Err(error(range, "an extension cannot change an inherited field type"));
    }
    if previous.required && !schema.required {
        return Err(error(range, "an extension cannot make a required field optional"));
    }
    Ok(())
}

fn schema_field(
    field: ast::Attr,
    inherited: &mut Vec<FieldSchema>,
    content: bool,
    over: &mut Vec<(SrcRange, SrcRange)>,
) -> Result<()> {
    {
        let previous = inherited.iter().find(|entry| entry.name == field.key).cloned();
        let mut schema = previous.clone().unwrap_or(FieldSchema {
            name: field.key.clone(),
            ty: FieldType::Any,
            required: false,
            default: None,
            role: None,
            value: None,
            range: field.range,
        });
        schema.range = field.range;
        // where this descriptor states a default and a value
        let mut stated = (None, None);
        for descriptor in schema_entries(&field.value)? {
            match descriptor.key.as_str() {
                "type" => {
                    schema.ty = schema_type(&descriptor)?;
                }
                "required" => match descriptor.value.kind {
                    ast::ExprKind::Bool(value) => schema.required = value,
                    _ => return Err(error(descriptor.range, "required must be a literal boolean")),
                },
                "role" => schema.role = Some(schema_string(&descriptor.value)?),
                "default" => {
                    let value = expr::lower(descriptor.value, &[], &mut |expr| {
                        Err(error(expr.range, "schema defaults cannot reference instances"))
                    })?;
                    if !expr::constant(&value) {
                        return Err(error(descriptor.range, "schema defaults must be constant"));
                    }
                    schema.default = Some(value);
                    stated.0 = Some(descriptor.range);
                }
                // the expression is kept by its location and lowered for each instance
                "value" if content => {
                    schema.value = Some(descriptor.range);
                    stated.1 = Some(descriptor.range);
                }
                "value" => {
                    return Err(error(
                        descriptor.range,
                        "a property descriptor takes no value, only a content field is computed",
                    ));
                }
                _ => {
                    return Err(error(
                        descriptor.range,
                        format!("unknown schema descriptor `{}`", descriptor.key),
                    ));
                }
            }
        }
        // a field has a default or a value, and stating one replaces an inherited other
        match stated {
            (Some(_), Some(at)) => return Err(error(at, "a field takes a default or a value, not both")),
            (Some(_), None) => schema.value = None,
            (None, Some(stated)) => {
                schema.default = None;
                // an object stated over an inherited object is merged over it, like one an instance writes
                if let Some(inherited) = previous.as_ref().and_then(|previous| previous.value) {
                    over.push((stated, inherited));
                }
            }
            (None, None) => {}
        }
        if let Some(previous) = &previous {
            narrows(previous, &schema, field.range)?;
        }
        if let Some(default) = &schema.default {
            expr::schema_type(
                ReferenceValue {
                    value: default.clone(),
                    bindings: Vec::new(),
                },
                schema.ty,
                schema.range,
            )?;
        }
        if let Some(index) = inherited.iter().position(|entry| entry.name == schema.name) {
            inherited[index] = schema;
        } else {
            inherited.push(schema);
        }
    }
    Ok(())
}

// the key of a property or field, without its value
fn key_range(field: &ast::Attr) -> SrcRange {
    SrcRange {
        end: field.range.start + field.key.len(),
        ..field.range
    }
}

fn distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (i, a) in left.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in right.iter().enumerate() {
            let substitution = diagonal + usize::from(a != *b);
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[right.len()]
}

// names the closest known name when a misspelling is within two edits of it
pub(crate) fn suggestion<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> String {
    known
        .map(|candidate| (distance(name, candidate), candidate))
        .filter(|(distance, candidate)| *distance <= 2 && *distance < candidate.len())
        .min()
        .map(|(_, candidate)| format!(", did you mean `{candidate}`?"))
        .unwrap_or_default()
}

// what to write in place of a kind the language no longer has
pub(crate) fn renamed_kind(construct: Construct, name: &str) -> Option<&'static str> {
    match (construct, name) {
        (Construct::Split, "weighted") => Some("use an exclusive split with branch weights"),
        (Construct::Split, "repeat") => Some("use each over an integer interval"),
        (Construct::Vertex, "node") => Some("use vertex"),
        (Construct::Vertex, "network") => Some("use subgraph and list its members inside the parentheses"),
        (Construct::Vertex, "relation") => Some("use hyperedge"),
        (Construct::Edge, "next") => Some("use control"),
        (Construct::Edge, "feeds") => Some("use data"),
        (Construct::Edge, "requires") => Some("use depends"),
        (Construct::Split, "fork") => Some("use split"),
        (Construct::Split, "conditional") => Some("use inclusive"),
        (Construct::Join, "junction") => Some("use join"),
        (Construct::Join, "accumulate") => Some("use synchronize"),
        (Construct::Join, "merge") => Some("use multimerge"),
        (Construct::Join, "first") => Some("use discriminator"),
        (Construct::Join, "quorum") => Some("use partial"),
        _ => None,
    }
}

// what to write in place of a property the language no longer has
fn renamed_property(construct: Construct, name: &str) -> Option<&'static str> {
    match (construct, name) {
        (Construct::Edge, "when") => Some("use `guard`"),
        (Construct::Edge, "order") => Some("use `rank`"),
        _ => None,
    }
}

// a field older shapes wrote that no kind takes now
fn removed_field(construct: Construct, name: &str) -> Option<&'static str> {
    match (construct, name) {
        (Construct::Vertex, "wait") => Some("put a `timer` vertex before the step"),
        _ => None,
    }
}

fn construct_named(name: &str) -> Option<Construct> {
    [
        Construct::Vertex,
        Construct::Edge,
        Construct::Split,
        Construct::Join,
        Construct::Transition,
    ]
    .into_iter()
    .find(|construct| construct.name() == name)
}

// what a definition head declares
#[derive(Clone, Copy, PartialEq, Eq)]
enum Defined {
    Kind(Construct),
    Schema,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Relation {
    Extends,
    Has,
    On,
    Provides,
    Requires,
    Emits,
    Accepts,
    Times,
}

impl Relation {
    fn name(self) -> &'static str {
        match self {
            Self::Extends => "extends",
            Self::Has => "has",
            Self::On => "on",
            Self::Provides => "provides",
            Self::Requires => "requires",
            Self::Emits => "emits",
            Self::Accepts => "accepts",
            Self::Times => "times",
        }
    }

    fn named(name: &str) -> Option<Self> {
        [
            Self::Extends,
            Self::Has,
            Self::On,
            Self::Provides,
            Self::Requires,
            Self::Emits,
            Self::Accepts,
            Self::Times,
        ]
        .into_iter()
        .find(|r| r.name() == name)
    }
}

// which list of a kind a trait entry lands in
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Entry {
    Property,
    Field,
    Provides,
    Requires,
}

#[derive(Clone)]
struct Relationship {
    relation: Relation,
    target: String,
    // context keys, for provides and requires
    keys: Vec<ast::Attr>,
    // the connector and its target
    range: SrcRange,
}

struct DefinitionEntry<'a> {
    name: &'a str,
    defined: Defined,
    head: &'a ast::GraphVertexDecl,
    relationships: Vec<Relationship>,
    range: SrcRange,
}

// kinds and traits resolve together because they share one namespace
#[derive(Default)]
struct Definitions<'a> {
    // the name each built kind goes by, which is its qualified name when another definition has its own
    built_names: Vec<String>,
    entries: Vec<DefinitionEntry<'a>>,
    names: HashMap<&'a str, usize>,
    // position within the model's kind or trait table
    ids: Vec<usize>,
    states: Vec<u8>,
    kinds: Vec<Option<Kind>>,
    schemas: Vec<Option<Schema>>,
    // the trait entry that supplied a property, field or context key of a kind
    registered_origins: HashMap<String, HashMap<(Entry, String), usize>>,
    origins: Vec<HashMap<(Entry, String), usize>>,
    // each value an extension states over one it inherits, in the order the definitions resolve
    over: Vec<(SrcRange, SrcRange)>,
    // kinds a provider built in Rust, which give a definition of the same name its trait answers
    built: Vec<KindDef>,
    registered: HashMap<String, (KindId, Kind)>,
}

impl<'a> Definitions<'a> {
    fn add(
        &mut self,
        name: &'a str,
        defined: Defined,
        head: &'a ast::GraphVertexDecl,
        relationships: Vec<Relationship>,
        range: SrcRange,
        broken: bool,
    ) {
        let id = self
            .entries
            .iter()
            .filter(|entry| (entry.defined == Defined::Schema) == (defined == Defined::Schema))
            .count();
        self.names.insert(name, self.entries.len());
        self.entries.push(DefinitionEntry {
            name,
            defined,
            head,
            relationships,
            range,
        });
        self.ids.push(if defined == Defined::Schema {
            id
        } else {
            id + self.registered.len()
        });
        // malformed relationships were reported where they were read
        self.states.push(if broken { FAILED } else { PENDING });
        self.kinds.push(None);
        self.schemas.push(None);
        self.origins.push(HashMap::new());
    }

    fn enter(&mut self, index: usize, cycle: &str) -> Result<()> {
        match self.states[index] {
            FAILED => Err(Vec::new()),
            RESOLVING => Err(error(self.entries[index].range, cycle)),
            _ => {
                self.states[index] = RESOLVING;
                Ok(())
            }
        }
    }

    fn resolve_schema(&mut self, index: usize) -> Result<Schema> {
        if let Some(resolved) = &self.schemas[index] {
            return Ok(resolved.clone());
        }
        self.enter(index, "circular schema extension")?;
        let resolved = self.resolve_schema_definition(index);
        self.states[index] = if resolved.is_ok() { RESOLVED } else { FAILED };
        self.schemas[index] = resolved.as_ref().ok().cloned();
        resolved
    }

    fn resolve_schema_definition(&mut self, index: usize) -> Result<Schema> {
        let entry = &self.entries[index];
        let (name, head, range) = (entry.name, entry.head, entry.range);
        let relationships = entry.relationships.clone();
        let mut errors = Vec::new();
        let mut base = None;
        let mut extended = false;
        let mut on: Vec<(Construct, SrcRange)> = Vec::new();
        for relationship in &relationships {
            let target = relationship.target.as_str();
            match relationship.relation {
                Relation::Has => errors.extend(error(
                    relationship.range,
                    "a schema cannot have schemas, it may extend one schema",
                )),
                Relation::Provides | Relation::Requires => {}
                Relation::Emits | Relation::Accepts | Relation::Times => errors.extend(error(
                    relationship.range,
                    "only a vertex kind emits, accepts and times actions",
                )),
                Relation::On => match construct_named(target) {
                    Some(construct) => {
                        if !on.iter().any(|(listed, _)| *listed == construct) {
                            on.push((construct, relationship.range));
                        }
                    }
                    None => errors.extend(error(
                        relationship.range,
                        "`on` targets a construct: vertex, edge, split or join",
                    )),
                },
                Relation::Extends if extended => {
                    errors.extend(error(relationship.range, "a schema extends at most one schema"));
                }
                Relation::Extends => {
                    extended = true;
                    match self.names.get(target) {
                        Some(&found) if self.entries[found].defined == Defined::Schema => base = Some(found),
                        None if builtin_construct(target).is_none() && !self.registered.contains_key(target) => {
                            errors.extend(error(relationship.range, format!("unknown schema `{target}`")));
                        }
                        _ => errors.extend(error(
                            relationship.range,
                            format!("a schema can only extend a schema, `{target}` is a kind"),
                        )),
                    }
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let mut resolved = match base {
            Some(base) => {
                let mut resolved = self.resolve_schema(base)?;
                for (construct, at) in &on {
                    if !resolved.on.contains(construct) {
                        errors.extend(error(
                            *at,
                            format!(
                                "schema `{}` is not on {}, an extension can only narrow where it applies",
                                resolved.name,
                                construct.name()
                            ),
                        ));
                    }
                }
                resolved.base = Some(SchemaId(self.ids[base]));
                resolved
            }
            None => Schema {
                name: String::new(),
                base: None,
                on: Vec::new(),
                props: Vec::new(),
                fields: Vec::new(),
                provides: Vec::new(),
                requires: Vec::new(),
                range,
            },
        };
        resolved.name = name.to_owned();
        resolved.range = range;
        if !on.is_empty() {
            resolved.on = on.into_iter().map(|(construct, _)| construct).collect();
        }
        if resolved.on.is_empty() {
            errors.extend(error(range, "a schema needs at least one `on` relationship"));
        }
        let props = head.header.props.as_deref().unwrap_or(&[]);
        if let Err(diags) = schema_attrs(props, &mut resolved.props, false, &mut self.over) {
            errors.extend(diags);
        }
        let body = head.body.as_deref().unwrap_or(&[]);
        if let Err(diags) = schema_attrs(body, &mut resolved.fields, true, &mut self.over) {
            errors.extend(diags);
        }
        if let Some(field) = (resolved.fields.iter()).find(|field| resolved.props.iter().any(|prop| prop.name == field.name)) {
            let message = format!("`{}` is declared as both a property and a field", field.name);
            let mut at = field.range;
            at.end = at.start + field.name.len();
            errors.extend(error(at, message));
        }
        for relationship in &relationships {
            let keys = match relationship.relation {
                Relation::Provides => &mut resolved.provides,
                Relation::Requires => &mut resolved.requires,
                _ => continue,
            };
            if let Err(diags) = context_keys(relationship, keys) {
                errors.extend(diags);
            }
        }
        if !resolved.fields.is_empty() && resolved.on.iter().any(|construct| *construct != Construct::Vertex) {
            errors.extend(error(
                range,
                "only vertices have content fields, a schema with fields applies to vertex alone",
            ));
        }
        if resolved.fields.iter().any(|field| field.name == "kind") {
            errors.extend(error(range, "kind is reserved for the kind of a vertex"));
        }
        if resolved.fields.iter().any(|field| field.name == "props") {
            errors.extend(error(range, "props is reserved for vertex properties"));
        }
        if errors.is_empty() { Ok(resolved) } else { Err(errors) }
    }

    fn resolve_kind(&mut self, index: usize, construct: Construct) -> Result<Kind> {
        if let Some(kind) = &self.kinds[index] {
            return Ok(kind.clone());
        }
        self.enter(index, "circular kind extension")?;
        let resolved = self.resolve_kind_definition(index, construct);
        self.states[index] = if resolved.is_ok() { RESOLVED } else { FAILED };
        self.kinds[index] = resolved.as_ref().ok().cloned();
        resolved
    }

    fn attach<'b>(
        &mut self,
        kind: &mut Kind,
        has: impl Iterator<Item = (&'b str, SrcRange)>,
        origins: &mut HashMap<(Entry, String), usize>,
    ) -> Result<()> {
        let mut errors = Vec::new();
        // a dependency that already reported its own failure fails this kind without another diagnostic
        let mut failed = false;
        for (target, at) in has {
            let found = match self.names.get(target).copied() {
                Some(found) if self.entries[found].defined == Defined::Schema => found,
                None if builtin_construct(target).is_none() && !self.registered.contains_key(target) => {
                    errors.extend(error(at, format!("unknown schema `{target}`")));
                    continue;
                }
                _ => {
                    errors.extend(error(at, format!("`{target}` is a kind, not a schema")));
                    continue;
                }
            };
            let attached = match self.resolve_schema(found) {
                Ok(attached) => attached,
                Err(diags) => {
                    errors.extend(diags);
                    failed = true;
                    continue;
                }
            };
            if !attached.on.contains(&kind.construct) {
                errors.extend(error(at, format!("schema `{target}` is not on {}", kind.construct.name())));
                continue;
            }
            if kind.schemas.contains(&SchemaId(self.ids[found])) {
                continue;
            }
            // the trait and every trait it extends
            let mut lineage = vec![found];
            let mut next = attached.base;
            while let Some(base) = next {
                let Some(position) = (0..self.entries.len())
                    .find(|&entry| self.entries[entry].defined == Defined::Schema && self.ids[entry] == base.0)
                else {
                    break;
                };
                lineage.push(position);
                next = self.schemas[position].as_ref().and_then(|extended| extended.base);
            }
            for (entry, supplied) in [
                (Entry::Property, &attached.props),
                (Entry::Field, &attached.fields),
                (Entry::Provides, &attached.provides),
                (Entry::Requires, &attached.requires),
            ] {
                let (entries, what) = match entry {
                    Entry::Property => (&mut kind.props, "property"),
                    Entry::Field => (&mut kind.fields, "field"),
                    Entry::Provides => (&mut kind.provides, "provided context key"),
                    Entry::Requires => (&mut kind.requires, "required context key"),
                };
                for field in supplied {
                    let key = (entry, field.name.clone());
                    let Some(position) = entries.iter().position(|entry| entry.name == field.name) else {
                        entries.push(field.clone());
                        origins.insert(key, found);
                        continue;
                    };
                    match origins.get(&key).copied() {
                        // an extended trait already supplied this entry, the extension restricts it
                        Some(origin) if lineage.contains(&origin) => match narrows(&entries[position], field, at) {
                            Ok(()) => {
                                entries[position] = field.clone();
                                origins.insert(key, found);
                            }
                            Err(diags) => errors.extend(diags),
                        },
                        Some(origin) => errors.extend(error(
                            at,
                            format!(
                                "{what} `{}` is declared by both schema `{}` and schema `{target}`",
                                field.name, self.entries[origin].name
                            ),
                        )),
                        None => errors.extend(error(
                            at,
                            format!(
                                "schema `{target}` declares {what} `{}`, which `{}` already has from its base",
                                field.name, kind.name
                            ),
                        )),
                    }
                }
            }
            for member in lineage {
                let id = SchemaId(self.ids[member]);
                if !kind.schemas.contains(&id) {
                    kind.schemas.push(id);
                }
            }
        }
        if failed && errors.is_empty() {
            return Err(errors);
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    fn resolve_kind_definition(&mut self, index: usize, construct: Construct) -> Result<Kind> {
        let entry = &self.entries[index];
        let (name, head, range) = (entry.name, entry.head, entry.range);
        let relationships = entry.relationships.clone();
        let mut errors = Vec::new();
        let mut base = None;
        let mut has = Vec::new();
        let mut context = Vec::new();
        let mut emits = Vec::new();
        let mut accepts = Vec::new();
        let mut times = Vec::new();
        for relationship in &relationships {
            match relationship.relation {
                Relation::On => errors.extend(error(relationship.range, "`on` belongs to a schema definition")),
                Relation::Has => has.push(relationship),
                Relation::Provides | Relation::Requires => context.push(relationship),
                Relation::Emits | Relation::Accepts | Relation::Times if construct != Construct::Vertex => errors.extend(
                    error(relationship.range, "only a vertex kind emits, accepts and times actions"),
                ),
                Relation::Emits => emits.push(relationship.target.clone()),
                Relation::Accepts => accepts.push(relationship.target.clone()),
                Relation::Times => times.push(relationship.target.clone()),
                Relation::Extends if base.is_some() => {
                    errors.extend(error(relationship.range, "a kind extends one base"));
                }
                Relation::Extends => base = Some(relationship),
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let crosses = |at: SrcRange| error(at, "kind extension crosses graph construct categories");
        let root = |base: &str, at: SrcRange| {
            let def = kinds::named(construct, base).unwrap_or_else(|| kinds::root(construct));
            let description = def.description();
            // what a built-in declares is reported at the kind that inherits it
            let placed = |schemas: &[FieldSchema]| -> Vec<FieldSchema> {
                (schemas.iter().cloned())
                    .map(|mut schema| {
                        schema.range = at;
                        schema
                    })
                    .collect()
            };
            Kind {
                name: String::new(),
                base: base.to_owned(),
                base_kind: None,
                construct,

                direction: description.direction,
                props: placed(&description.properties),
                fields: Vec::new(),
                // the built-in vertex kinds take any content field
                open: true,
                provides: placed(&description.provides),
                requires: placed(&description.requires),
                schemas: Vec::new(),
                def: def.clone(),
                range: at,
            }
        };
        let mut origins = HashMap::new();
        let mut kind = match base {
            None if matches!(head.header.kind.as_str(), "graph" | "subgraph") => root(&head.header.kind, range),
            None => root(construct.name(), range),
            Some(relationship) => {
                let target = relationship.target.as_str();
                match self.names.get(target).copied() {
                    Some(found) => {
                        let Defined::Kind(base_construct) = self.entries[found].defined else {
                            return Err(error(
                                relationship.range,
                                format!("a kind cannot extend a schema, attach `{target}` with has"),
                            ));
                        };
                        if base_construct != construct {
                            return Err(crosses(relationship.range));
                        }
                        let mut kind = self.resolve_kind(found, base_construct)?;
                        kind.base_kind = Some(KindId(self.ids[found]));
                        kind.base = target.to_owned();
                        origins = self.origins[found].clone();
                        kind
                    }
                    None if self.registered.contains_key(target) => {
                        let (id, base) = &self.registered[target];
                        if base.construct != construct {
                            return Err(crosses(relationship.range));
                        }
                        origins = self.registered_origins.get(target).cloned().unwrap_or_default();
                        let mut inherited = base.clone();
                        inherited.base = target.to_owned();
                        inherited.base_kind = Some(*id);
                        inherited
                    }
                    None => {
                        let found = builtin_construct(target).ok_or_else(|| {
                            let built_in = kinds::all();
                            let known = (built_in.iter().map(|kind| kind.name()))
                                .chain(self.names.keys().copied())
                                .chain(self.registered.keys().map(String::as_str));
                            let hint = match renamed_kind(construct, target) {
                                Some(replacement) => format!(", {replacement}"),
                                None => suggestion(target, known),
                            };
                            error(relationship.range, format!("unknown base kind `{target}`{hint}"))
                        })?;
                        if found != construct && kinds::named(construct, target).is_none() {
                            return Err(crosses(relationship.range));
                        }
                        root(target, range)
                    }
                }
            }
        };
        if matches!(head.header.kind.as_str(), "graph" | "subgraph")
            && !kind.def.derives(kinds::named(construct, &head.header.kind).unwrap())
        {
            return Err(error(
                head.header.kind_range,
                format!("a {} definition requires a {} base", head.header.kind, head.header.kind),
            ));
        }
        kind.name = name.to_owned();
        kind.range = range;
        self.attach(&mut kind, has.into_iter().map(|r| (r.target.as_str(), r.range)), &mut origins)?;
        let mut props = head.header.props.as_deref().unwrap_or(&[]).to_vec();
        // a declared kind is closed unless it says otherwise, and a closed base stays closed
        let base_open = std::mem::replace(&mut kind.open, false);
        if construct == Construct::Vertex {
            // open is a reserved header key on vertex kinds, not a property descriptor
            let mut seen = false;
            props.retain(|field| {
                if field.key != "open" {
                    return true;
                }
                match field.value.kind {
                    _ if seen => errors.extend(error(field.range, "duplicate schema key")),
                    ast::ExprKind::Bool(true) if !base_open => {
                        errors.extend(error(field.range, "a kind cannot reopen the closed root of its base"));
                    }
                    ast::ExprKind::Bool(open) => kind.open = open,
                    _ => errors.extend(error(field.range, "open must be a literal boolean")),
                }
                seen = true;
                false
            });
        }
        if construct == Construct::Edge {
            // direction is a reserved header key on edge kinds, not a property descriptor
            let mut seen = false;
            props.retain(|field| {
                if field.key != "direction" {
                    return true;
                }
                if seen {
                    errors.extend(error(field.range, "duplicate schema key"));
                } else if let Err(diags) = kind_direction(field, &mut kind) {
                    errors.extend(diags);
                }
                seen = true;
                false
            });
        }
        if let Err(diags) = schema_attrs(&props, &mut kind.props, false, &mut self.over) {
            errors.extend(diags);
        }
        let body = head.body.as_deref().unwrap_or(&[]);
        let action = construct == Construct::Edge && kind.def.derives(kinds::Action);
        if construct != Construct::Vertex && !action && !body.is_empty() {
            errors.extend(error(body[0].range, "only vertex kinds and action kinds have body fields"));
        } else if let Err(diags) = schema_attrs(body, &mut kind.fields, true, &mut self.over) {
            errors.extend(diags);
        }
        if let Some(field) = kind
            .fields
            .iter()
            .find(|field| kind.props.iter().any(|prop| prop.name == field.name))
        {
            let message = format!("`{}` is declared as both a property and a field", field.name);
            let mut at = field.range;
            at.end = at.start + field.name.len();
            errors.extend(error(at, message));
        }
        if kind.fields.iter().any(|field| field.name == "kind") {
            errors.extend(error(kind.range, "kind is reserved for the kind of a vertex"));
        }
        if kind.fields.iter().any(|field| field.name == "props") {
            errors.extend(error(kind.range, "props is reserved for vertex properties"));
        }
        for relationship in context {
            let keys = match relationship.relation {
                Relation::Provides => &mut kind.provides,
                _ => &mut kind.requires,
            };
            if let Err(diags) = context_keys(relationship, keys) {
                errors.extend(diags);
            }
        }
        // a kind built in Rust under this name answers the traits, and stands between the kind and its base
        let built = (self.built.iter().zip(&self.built_names))
            .find(|(built, known)| *known == name && built.description().construct == construct)
            .map(|(built, _)| built);
        let base = match built {
            // it extends what the definition extends, or what that was itself built on
            Some(built)
                if built.derives(kind.def.clone()) || built.base().is_some_and(|base| kind.def.derives(base.clone())) =>
            {
                built.clone()
            }
            Some(_) => {
                errors.extend(error(
                    range,
                    format!("the kind built as `{name}` does not extend what this definition extends"),
                ));
                kind.def.clone()
            }
            None => kind.def.clone(),
        };
        if errors.is_empty() {
            self.origins[index] = origins;
            // until here the kind held the definition of its base
            kind.def = define(&kind, base, [&emits, &accepts, &times]);
            Ok(kind)
        } else {
            Err(errors)
        }
    }
}

// makes an authored kind with the builders a provider uses: its base, and the schema it resolved to
fn define(kind: &Kind, base: KindDef, [emits, accepts, times]: [&[String]; 3]) -> KindDef {
    use crate::ext::{edge, join, split, transition, vertex};
    // every building block takes the same schema entries
    macro_rules! schema {
        ($builder:expr) => {{
            let mut builder = $builder;
            for property in &kind.props {
                builder = builder.property_schema(property.clone());
            }
            for key in &kind.provides {
                builder = builder.provides_schema(key.clone());
            }
            for key in &kind.requires {
                builder = builder.requires_schema(key.clone());
            }
            builder
        }};
    }
    // resolution already refused a base of another construct
    let crossed = "a kind extends a kind of its own construct";
    match kind.construct {
        Construct::Vertex => {
            let mut builder = schema!(vertex(&kind.name).extends(VertexKind::try_from(base).expect(crossed)));
            for field in &kind.fields {
                builder = builder.field_schema(field.clone());
            }
            for action in emits {
                builder = builder.emits(action);
            }
            for action in accepts {
                builder = builder.accepts(action);
            }
            for action in times {
                builder = builder.times(action);
            }
            let builder = if kind.open { builder.open() } else { builder.closed() };
            builder.build().into()
        }
        Construct::Edge => {
            let mut builder = schema!(edge(&kind.name).extends(EdgeKind::try_from(base).expect(crossed)));
            for field in &kind.fields {
                builder = builder.field_schema(field.clone());
            }
            let builder = match kind.direction {
                Some(Directions::Directed) => builder.directed(),
                Some(Directions::Undirected) => builder.undirected(),
                Some(Directions::Either) | None => builder.either(),
            };
            builder.build().into()
        }
        Construct::Split => schema!(split(&kind.name).extends(SplitKind::try_from(base).expect(crossed)))
            .build()
            .into(),
        Construct::Join => schema!(join(&kind.name).extends(JoinKind::try_from(base).expect(crossed)))
            .build()
            .into(),
        Construct::Transition => schema!(transition(&kind.name).extends(TransitionKind::try_from(base).expect(crossed)))
            .build()
            .into(),
    }
}

impl Model {
    /// Whether either resolved endpoint is a vertex set.
    pub fn is_hyperedge(&self, id: EdgeId) -> bool {
        let edge = &self.edges[id.0];
        [edge.source, edge.target]
            .into_iter()
            .any(|end| self.kind_of(end).derives(kinds::Set))
    }

    /// The kind of an element, as the language reads it.
    ///
    /// An element whose kind failed to resolve reads as the root of its construct.
    pub fn kind_of(&self, element: ElementId) -> KindDef {
        match element {
            ElementId::Vertex(id) => self.vertices[id.0].def.clone(),
            ElementId::Connection(_, _) => kinds::root(Construct::Edge),
            ElementId::Edge(id) => self.edges[id.0].def.clone(),
            ElementId::Split(id) => self.splits[id.0].def.clone(),
            ElementId::Join(id) => self.joins[id.0].def.clone(),
        }
    }

    fn definition(&self, construct: Construct, name: &str) -> KindDef {
        match self.kind_names.get(name) {
            Some(id) => self.kinds[id.0].def.clone(),
            None => kinds::named(construct, name).unwrap_or_else(|| kinds::root(construct)),
        }
    }
}

fn step_range(step: &ast::GraphStep) -> SrcRange {
    match step {
        ast::GraphStep::Edge(edge) => edge.range,
        ast::GraphStep::Split(split) => split.range,
        ast::GraphStep::Arms(arms) => step_range(&arms[0][0]),
    }
}

// every relationship is one edge from the definition head
fn relationships(steps: &[ast::GraphStep]) -> (Vec<Relationship>, Diags) {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    let arms: Vec<&[ast::GraphStep]> = match steps {
        [ast::GraphStep::Arms(arms)] => arms.iter().map(Vec::as_slice).collect(),
        _ => vec![steps],
    };
    for arm in arms {
        let Some((first, rest)) = arm.split_first() else { continue };
        match first {
            ast::GraphStep::Edge(step) => match relationship(step) {
                Ok(relationship) => found.push(relationship),
                Err(diags) => errors.extend(diags),
            },
            other => errors.extend(error(step_range(other), "a definition takes relationship edges only")),
        }
        if let Some(next) = rest.first() {
            errors.extend(error(
                step_range(next),
                "a relationship starts at the definition header, write each one on its own aligned line",
            ));
        }
    }
    (found, errors)
}

fn relationship(step: &ast::GraphEdgeStep) -> Result<Relationship> {
    let [header] = step.edges.as_slice() else {
        return Err(error(step.range, "a relationship edge states one relationship"));
    };
    let relation = Relation::named(&header.kind).ok_or_else(|| {
        error(
            header.range,
            format!(
                "unknown relationship `{}`, expected extends, has, on, provides, requires, emits, accepts or times",
                header.kind
            ),
        )
    })?;
    let context = matches!(relation, Relation::Provides | Relation::Requires);
    if header.name.is_some() || (!context && header.props.is_some()) {
        return Err(error(
            header.range,
            if context {
                "a relationship edge has no name"
            } else {
                "a relationship edge has no name and no properties"
            },
        ));
    }
    if !step.series.is_empty() || step.backward || step.direction != Direction::Directed {
        return Err(error(step.range, "a relationship edge is written -|:kind|->"));
    }
    let target = match &step.target {
        ast::GraphVertex::Reference(ast::Expr {
            kind:
                ast::ExprKind::GraphRef {
                    kind: ast::GraphReferenceKind::Vertex,
                    target,
                },
            ..
        }) => match &target.kind {
            ast::ExprKind::Ref { path } if path.len() == 1 => Some(path[0].clone()),
            _ => None,
        },
        _ => None,
    };
    let Some(target) = target else {
        return Err(error(step.range, "a relationship target references a definition by name"));
    };
    let keys = header.props.clone().unwrap_or_default();
    if context && (target != "context" || keys.is_empty()) {
        return Err(error(
            step.range,
            format!(
                "`{}` lists context keys and targets context, written -|:{}{{key: {{type: \"any\"}}}}|->(context)",
                header.kind, header.kind
            ),
        ));
    }
    Ok(Relationship {
        relation,
        target,
        keys,
        range: step.range,
    })
}

fn kind_direction(field: &ast::Attr, kind: &mut Kind) -> Result<()> {
    let direction = match schema_string(&field.value)?.as_str() {
        "directed" => Directions::Directed,
        "undirected" => Directions::Undirected,
        "either" => Directions::Either,
        _ => return Err(error(field.range, "direction must be directed, undirected or either")),
    };
    if kind.direction != Some(Directions::Either) && kind.direction != Some(direction) {
        return Err(error(
            field.range,
            "an extension cannot widen or contradict its base direction",
        ));
    }
    kind.direction = Some(direction);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MatchId {
    Instance(ElementId),
    Definition(DefinitionId),
}

impl MatchId {
    fn instance(self, range: SrcRange) -> Result<ElementId> {
        match self {
            Self::Instance(id) => Ok(id),
            Self::Definition(_) => Err(error(range, "this position requires a graph instance")),
        }
    }
}

#[derive(Clone, Default)]
struct Trail<'p> {
    definitions: bool,
    end: Option<MatchId>,
    elements: Vec<MatchId>,
    edges: BTreeSet<MatchId>,
    repeated: BTreeSet<&'p str>,
    routes: BTreeMap<&'p str, Vec<MatchId>>,
    names: BTreeMap<&'p str, MatchId>,
    captures: BTreeMap<&'p str, Vec<MatchId>>,
}

impl<'p> Trail<'p> {
    fn capture(&mut self, name: Option<&'p str>, element: MatchId) -> bool {
        if let Some(name) = name {
            if self
                .captures
                .iter()
                .any(|(other, values)| *other != name && values.contains(&element))
            {
                return false;
            }
            self.captures.entry(name).or_default().push(element);
        }
        if self.elements.last() != Some(&element) {
            self.elements.push(element);
        }
        true
    }
}

fn array(values: impl IntoIterator<Item = Value>) -> Value {
    Value::Array(Array {
        elem: values.into_iter().map(ArrayElem::Item).collect(),
    })
}

fn field(key: &str, value: Value) -> ObjectField {
    ObjectField {
        key: key.to_owned(),
        value,
    }
}

fn query_field<'a>(row: &'a Object, name: &str) -> Option<&'a Value> {
    row.elem.iter().rev().find(|f| f.key == name).map(|f| &f.value)
}

impl Modeler {
    fn match_row(&mut self, trail: &Trail<'_>, range: SrcRange) -> Object {
        let mut elem = Vec::new();
        for (&name, ids) in &trail.captures {
            let value = match ids.as_slice() {
                [one] if !trail.repeated.contains(name) => self.match_value(*one, range),
                ids => array(ids.iter().map(|id| self.match_value(*id, range))),
            };
            elem.push(field(name, value));
        }
        for (&name, ids) in &trail.routes {
            elem.push(field(name, array(ids.iter().map(|id| self.match_value(*id, range)))));
        }
        Object { elem }
    }

    fn selected_id(&self, value: Value, range: SrcRange) -> Result<MatchId> {
        match value {
            Value::GraphRef { ref_id, .. } => Ok(MatchId::Instance(self.model.refs[ref_id.0].target)),
            Value::DefinitionRef { target, .. } => Ok(MatchId::Definition(target)),
            _ => Err(error(range, "this selection requires a graph element")),
        }
    }

    fn query_expr(
        &mut self,
        expr: &ast::Expr,
        row: &Object,
        members: Option<&[Object]>,
        owner: Option<ElementId>,
    ) -> Result<Value> {
        expr::lower_scoped(
            expr.clone(),
            &self.functions.clone(),
            &mut |expr| {
                let range = expr.range;
                let value = match &expr.kind {
                    ExprKind::Func { name, args } => {
                        let members = members.ok_or_else(|| error(range, "an aggregate requires a group projection"))?;
                        match (name.as_str(), args.as_slice()) {
                            ("count", []) => Value::Num(Number::Int(members.len() as i64)),
                            ("collect", [arg]) => array(
                                members
                                    .iter()
                                    .map(|r| self.query_expr(arg, r, None, owner))
                                    .collect::<Result<Vec<_>>>()?,
                            ),
                            _ => return Err(error(range, "use count() or collect(expression)")),
                        }
                    }
                    ExprKind::Ref { path } if path.first().is_some_and(|name| query_field(row, name).is_some()) => {
                        let mut cursor = Cursor::Value(self.reference_value(query_field(row, &path[0]).unwrap().clone()));
                        for key in &path[1..] {
                            cursor = self.member(cursor, key, range)?;
                        }
                        return self.finish(cursor, range);
                    }
                    ExprKind::GraphRef { kind, target } | ExprKind::GraphMember { kind, target, .. } => {
                        let value = self.query_expr(target, row, members, owner)?;
                        let cursor = Cursor::Value(self.reference_value(value));
                        let cursor = if let ExprKind::GraphMember { name, .. } = &expr.kind {
                            self.graph_member(cursor, name, *kind, range)?
                        } else {
                            self.graph_boundary(cursor, *kind, range)?
                        };
                        return self.finish(cursor, range);
                    }
                    ExprKind::Index { target, index } => {
                        let value = self.query_expr(target, row, members, owner)?;
                        let key = self.query_expr(index, row, members, owner)?;
                        let value = self.reference_value(value);
                        if let Value::Str(key) = key {
                            let cursor = self.member(Cursor::Value(value), &key, range)?;
                            return self.finish(cursor, range);
                        }
                        return expr::index(value, key, range);
                    }
                    ExprKind::Slice { target, start, end } => {
                        let value = self.query_expr(target, row, members, owner)?;
                        let mut bound = |e: &Option<Box<ast::Expr>>| {
                            e.as_ref().map(|e| self.query_expr(e, row, members, owner)).transpose()
                        };
                        let (start, end) = (bound(start)?, bound(end)?);
                        return expr::slice(self.reference_value(value), start, end, range);
                    }
                    _ => return self.resolve_value(expr, owner),
                };
                Ok(self.reference_value(value))
            },
            true,
        )
    }

    fn pattern_values(&mut self, pattern: &GraphPattern, owner: Option<ElementId>) -> Result<Value> {
        self.query_results(pattern, owner).map(array)
    }

    fn query_results(&mut self, pattern: &GraphPattern, owner: Option<ElementId>) -> Result<Vec<Value>> {
        let prop = |name| pattern.props.iter().find(|p| p.key == name).map(|p| &p.value);
        let accessor = pattern.access.as_ref().map(|name| {
            ast::Expr::new(
                ExprKind::Ref {
                    path: vec![name.clone()],
                },
                pattern.range,
            )
        });
        if accessor.is_some() && prop("select").is_some() {
            return Err(error(pattern.range, "use a single projection for the pattern"));
        }
        let select = prop("select").or(accessor.as_ref());
        let group = prop("group");
        let keys = group.map(key_names).transpose()?.unwrap_or_default();
        let mut guaranteed = BTreeSet::new();
        validate_names(pattern, &mut guaranteed);
        let projection = select.map(ProjectionReads::of).transpose()?.unwrap_or_default();
        let grouped = group.is_some() || projection.aggregate;
        projection.check(pattern, &guaranteed, grouped, &keys)?;
        if let Some(expr) = group {
            let reads = ProjectionReads::of(expr)?;
            reads.check(pattern, &guaranteed, false, &[])?;
            if reads.aggregate {
                return Err(error(expr.range, "a group key cannot aggregate its members"));
            }
        }
        let distinct = match prop("distinct") {
            None => false,
            Some(ast::Expr {
                kind: ExprKind::Bool(b), ..
            }) => *b,
            Some(e) => return Err(error(e.range, "distinct requires a boolean")),
        };
        let limit = if let Some(e) = prop("limit") {
            match self.query_expr(e, &Object::default(), None, owner)? {
                Value::Num(Number::Int(n)) if n >= 0 => usize::try_from(n).unwrap_or(usize::MAX),
                _ => return Err(error(e.range, "limit requires a nonnegative integer")),
            }
        } else {
            usize::MAX
        };
        let order = order_keys(prop("order"))?;
        let mut result_fields = keys.clone();
        if let Some(ast::Expr {
            kind: ExprKind::Object(items),
            ..
        }) = select
        {
            result_fields.extend(items.iter().filter_map(|item| match item {
                ast::ObjectItem::Attr(attr) => Some(attr.key.clone()),
                _ => None,
            }));
        }
        for expr in prop("having").into_iter().chain(order.iter().map(|(expr, _)| *expr)) {
            ProjectionReads::of(expr)?.check(pattern, &guaranteed, grouped, &result_fields)?;
        }
        let trails = self.pattern_trails(pattern, owner)?;
        let mut groups = Vec::<(Object, Vec<Object>)>::new();
        let mut indices = BTreeMap::new();
        if group.is_none() && grouped {
            groups.push((Object::default(), Vec::new()));
        }
        for trail in trails {
            let row = self.match_row(&trail, pattern.range);
            if let Some(e) = group {
                let value = self.query_expr(e, &row, None, owner)?;
                let key = self.query_key(&value, e.range)?;
                let index = *indices.entry(key).or_insert_with(|| {
                    let fields = match value {
                        Value::Object(object) if matches!(e.kind, ExprKind::Object(_)) => object,
                        value => Object {
                            elem: vec![field(&keys[0], value)],
                        },
                    };
                    groups.push((fields, Vec::new()));
                    groups.len() - 1
                });
                groups[index].1.push(row);
            } else if grouped {
                groups[0].1.push(row);
            } else {
                groups.push((row, Vec::new()));
            }
        }
        let mut results = Vec::new();
        let mut seen = BTreeSet::new();
        for (mut scope, rows) in groups {
            let members = grouped.then_some(rows.as_slice());
            let value = if let Some(e) = select {
                self.query_expr(e, &scope, members, owner)?
            } else {
                if grouped {
                    scope
                        .elem
                        .push(field("members", array(rows.iter().cloned().map(Value::Object))));
                }
                Value::Object(scope.clone())
            };
            if let Value::Object(object) = &value {
                scope.elem.extend(object.elem.iter().cloned());
            }
            if let Some(e) = prop("having") {
                match self.query_expr(e, &scope, members, owner)? {
                    Value::Bool(true) => (),
                    Value::Bool(false) => continue,
                    _ => return Err(error(e.range, "having requires a constant boolean")),
                }
            }
            if distinct && !seen.insert(self.query_key(&value, pattern.range)?) {
                continue;
            }
            let mut sort = Vec::with_capacity(order.len());
            for &(expr, _) in &order {
                let value = self.query_expr(expr, &scope, members, owner)?;
                sort.push(self.query_key(&value, expr.range)?);
            }
            results.push((sort, value));
        }
        if !order.is_empty() {
            results.sort_by(|(a, _), (b, _)| {
                a.iter()
                    .zip(b)
                    .zip(&order)
                    .map(|((a, b), (_, desc))| if *desc { b.cmp(a) } else { a.cmp(b) })
                    .find(|cmp| !cmp.is_eq())
                    .unwrap_or(Ordering::Equal)
            });
        }
        Ok(results.into_iter().take(limit).map(|(_, value)| value).collect())
    }

    fn query_key(&self, value: &Value, range: SrcRange) -> Result<QueryKey> {
        Ok(match value {
            Value::Null => QueryKey::Null,
            Value::Bool(v) => QueryKey::Bool(*v),
            Value::Str(v) => QueryKey::Text(v.clone()),
            Value::Num(n) => QueryKey::Number(NumericKey(n.clone())),
            Value::GraphRef { ref_id, .. } => QueryKey::Element(MatchId::Instance(self.model.refs[ref_id.0].target)),
            Value::DefinitionRef { target, .. } => QueryKey::Element(MatchId::Definition(*target)),
            Value::Array(a) => QueryKey::Array(
                a.elem
                    .iter()
                    .map(|item| match item {
                        ArrayElem::Item(value) => self.query_key(value, range),
                        _ => Err(error(range, "a query key requires known array members")),
                    })
                    .collect::<Result<_>>()?,
            ),
            Value::Object(o) => QueryKey::Object(
                o.elem
                    .iter()
                    .map(|f| Ok((f.key.clone(), self.query_key(&f.value, range)?)))
                    .collect::<Result<_>>()?,
            ),
            _ => return Err(error(range, "a query key requires a compile-time value")),
        })
    }
}

#[derive(PartialEq, Eq, Ord, PartialOrd)]
enum QueryKey {
    Null,
    Bool(bool),
    Number(NumericKey),
    Text(String),
    Element(MatchId),
    Array(Vec<QueryKey>),
    Object(BTreeMap<String, QueryKey>),
}

struct NumericKey(Number);

impl Ord for NumericKey {
    fn cmp(&self, other: &Self) -> Ordering {
        fn mixed(i: i64, f: f64) -> Ordering {
            i128::from(i)
                .cmp(&(f as i128))
                .then_with(|| 0.0_f64.partial_cmp(&f.fract()).unwrap())
        }
        match (&self.0, &other.0) {
            (Number::Int(a), Number::Int(b)) => a.cmp(b),
            (Number::Float(a), Number::Float(b)) => a.partial_cmp(b).unwrap(),
            (Number::Int(i), Number::Float(f)) => mixed(*i, *f),
            (Number::Float(f), Number::Int(i)) => mixed(*i, *f).reverse(),
        }
    }
}
impl PartialOrd for NumericKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for NumericKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for NumericKey {}

fn key_names(expr: &ast::Expr) -> Result<Vec<String>> {
    let keys = match &expr.kind {
        ExprKind::Object(items) => items
            .iter()
            .map(|item| match item {
                ast::ObjectItem::Attr(attr) => Ok(attr.key.clone()),
                _ => Err(error(expr.range, "name each field in a composite group key")),
            })
            .collect::<Result<Vec<_>>>()?,
        ExprKind::Ref { path } => vec![path.last().unwrap().clone()],
        _ => vec!["key".to_owned()],
    };
    if keys.iter().any(|k| k == "members") {
        return Err(error(expr.range, "a group key collides with members"));
    }
    Ok(keys)
}

fn order_keys(order: Option<&ast::Expr>) -> Result<Vec<(&ast::Expr, bool)>> {
    let Some(expr) = order else { return Ok(Vec::new()) };
    let ExprKind::Array(entries) = &expr.kind else {
        return Err(error(expr.range, "order requires an array"));
    };
    entries
        .iter()
        .map(|entry| {
            if let ExprKind::Object(fields) = &entry.kind
                && let [ast::ObjectItem::Attr(attr)] = fields.as_slice()
                && matches!(attr.key.as_str(), "asc" | "desc")
            {
                return Ok((&attr.value, attr.key == "desc"));
            }
            Err(error(entry.range, "each order entry requires one asc or desc key"))
        })
        .collect()
}

#[derive(Default)]
struct ProjectionReads {
    aggregate: bool,
    reads: Vec<(String, SrcRange, bool)>,
}

impl ProjectionReads {
    fn of(expr: &ast::Expr) -> Result<Self> {
        let mut reads = Self::default();
        reads.visit(expr, false, &[])?;
        Ok(reads)
    }

    fn check(&self, pattern: &GraphPattern, guaranteed: &BTreeSet<&str>, grouped: bool, keys: &[String]) -> Result<()> {
        for (name, range, aggregated) in &self.reads {
            if !aggregated && keys.contains(name) {
                continue;
            }
            if pattern.declares(name, true) || pattern.declares(name, false) || pattern.names_path(name) {
                if !guaranteed.contains(name.as_str()) {
                    return Err(error(*range, format!("capture `{name}` may be absent from an alternative")));
                }
                if grouped && !aggregated {
                    return Err(error(*range, format!("grouped capture `{name}` requires aggregation")));
                }
            }
        }
        Ok(())
    }

    fn visit(&mut self, e: &ast::Expr, inside: bool, locals: &[String]) -> Result<()> {
        use ExprKind::*;
        let mut children = Vec::new();
        match &e.kind {
            Ref { path } if !locals.contains(&path[0]) => self.reads.push((path[0].clone(), e.range, inside)),
            Func { name, args } if matches!(name.as_str(), "count" | "collect") => {
                if inside || args.len() != usize::from(name == "collect") {
                    return Err(error(
                        e.range,
                        "use count() or collect(expression) without nested aggregation",
                    ));
                }
                self.aggregate = true;
                for arg in args {
                    self.visit(arg, true, locals)?;
                }
            }
            Array(args) | Func { args, .. } => children.extend(args),
            Object(items) => children.extend(items.iter().map(|i| match i {
                ast::ObjectItem::Attr(a) => &a.value,
                ast::ObjectItem::Spread(e) => e,
            })),
            Template(parts) => children.extend(parts.iter().filter_map(|p| match p {
                ast::TemplatePart::Ref { expr, .. } => Some(expr),
                _ => None,
            })),
            Slice { target, start, end } => {
                children.push(target.as_ref());
                children.extend(start.as_deref());
                children.extend(end.as_deref());
            }
            GraphRef { target, .. } | GraphMember { target, .. } | Spread(target) | Unary { operand: target, .. } => {
                children.push(target)
            }
            Index { target, index }
            | Binary {
                lhs: target, rhs: index, ..
            } => children.extend([target.as_ref(), index.as_ref()]),
            Cond { cond, then, otherwise } => children.extend([cond.as_ref(), then.as_ref(), otherwise.as_ref()]),
            For {
                bindings,
                collection,
                key,
                body,
                cond,
            } => {
                children.push(collection);
                let mut nested = locals.to_vec();
                nested.extend_from_slice(bindings);
                for e in key.iter().chain(cond).chain(std::iter::once(body)) {
                    self.visit(e, inside, &nested)?;
                }
            }
            _ => (),
        }
        for child in children {
            self.visit(child, inside, locals)?;
        }
        Ok(())
    }
}

fn bounds(count: Option<ast::PatternCount>) -> (u64, u64) {
    count.map_or((1, 1), |c| (c.min, c.max.unwrap_or(u64::MAX)))
}

// Collects the names a group gives its surroundings. A none group binds names for its own filter and gives none.
fn validate_names<'p>(group: &'p GraphPattern, names: &mut BTreeSet<&'p str>) {
    let inherited = names.clone();
    if group.kind != ast::PatternKind::None {
        names.extend(group.name.as_deref());
    }
    let mut common: Option<BTreeSet<&str>> = None;
    for path in &group.paths {
        let mut branch = if group.kind == ast::PatternKind::All {
            names.clone()
        } else {
            inherited.clone()
        };
        fn declared<'p>(vertex: &'p GraphPatternVertex, names: &mut BTreeSet<&'p str>) {
            match vertex {
                GraphPatternVertex::Reference(_) => (),
                GraphPatternVertex::Constraint(c) => names.extend(c.name.as_deref()),
                GraphPatternVertex::Set(members, _) => {
                    for member in members {
                        declared(member, names);
                    }
                }
            }
        }
        if let Some(vertex) = &path.start {
            declared(vertex, &mut branch);
        }
        for part in &path.parts {
            match part {
                PatternPart::Group(group) => validate_names(group, &mut branch),
                PatternPart::Step(step) => {
                    for c in &step.edges {
                        branch.extend(c.name.as_deref());
                    }
                    if let GraphPatternVertex::Constraint(c) = &step.target {
                        branch.extend(c.name.as_deref());
                    }
                }
            }
        }
        if group.kind == ast::PatternKind::Any {
            common = Some(match common {
                None => branch,
                Some(before) => before.intersection(&branch).copied().collect(),
            });
        } else if group.kind == ast::PatternKind::All {
            names.extend(branch);
        }
    }
    if let Some(common) = common {
        names.extend(common);
    }
}

#[derive(Clone, Copy)]
enum TrailCost {
    Integer(i128),
    Float(f64),
}

impl TrailCost {
    fn add(self, other: Self) -> Self {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(a + b),
            _ => Self::Float(self.float() + other.float()),
        }
    }

    fn float(self) -> f64 {
        match self {
            Self::Integer(n) => n as f64,
            Self::Float(n) => n,
        }
    }

    fn compare(self, other: Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => a.cmp(&b),
            _ => self.float().partial_cmp(&other.float()).unwrap(),
        }
    }
}

// A name keeps its identity along a path. Distinct names bind distinct elements.
fn bind_match<'p>(names: &mut BTreeMap<&'p str, MatchId>, name: Option<&'p str>, element: MatchId) -> bool {
    let Some(name) = name else { return true };
    if let Some(bound) = names.get(name) {
        return *bound == element;
    }
    if names.values().any(|bound| *bound == element) {
        return false;
    }
    names.insert(name, element);
    true
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Num(Number::Int(a)), Value::Num(Number::Int(b))) => a == b,
        (Value::Num(a), Value::Num(b)) => {
            let number = |n: &Number| match n {
                Number::Int(n) => *n as f64,
                Number::Float(n) => *n,
            };
            number(a) == number(b)
        }
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Null, Value::Null) => true,
        (Value::Array(a), Value::Array(b)) => {
            a.elem.len() == b.elem.len()
                && a.elem.iter().zip(&b.elem).all(|(a, b)| match (a, b) {
                    (ArrayElem::Item(a), ArrayElem::Item(b)) => same_value(a, b),
                    _ => false,
                })
        }
        (Value::Object(a), Value::Object(b)) => {
            a.elem.len() == b.elem.len()
                && a.elem.iter().all(|a| {
                    b.elem
                        .iter()
                        .find(|b| b.key == a.key)
                        .is_some_and(|b| same_value(&a.value, &b.value))
                })
        }
        _ => false,
    }
}

#[derive(Clone)]
enum Predicate {
    Constant(bool),
    Atom(usize),
    Not(Box<Predicate>),
    And(Box<Predicate>, Box<Predicate>),
    Or(Box<Predicate>, Box<Predicate>),
}
fn predicate_key(value: &Value) -> String {
    match value {
        Value::BindingRef(id, _) => format!("binding:{}", id.0),
        Value::Unary { op, operand, .. } => format!("{op:?}({})", predicate_key(operand)),
        Value::Binary { op, lhs, rhs, .. } => format!("{op:?}({},{})", predicate_key(lhs), predicate_key(rhs)),
        Value::Index { target, index, .. } => format!("index({},{})", predicate_key(target), predicate_key(index)),
        // function calls retain their source positions because they may sample independently
        _ => format!("{value:?}"),
    }
}

struct PredicateAtom {
    key: String,
    equality: Option<(String, Value)>,
}

fn normalize_predicate(value: &Value, bindings: &[Binding]) -> Value {
    match value {
        Value::BindingRef(id, _) => match &bindings[id.0].value {
            // a shared draw keeps its identity rather than becoming another call
            Value::Func { .. } => value.clone(),
            definition => normalize_predicate(definition, bindings),
        },
        Value::Unary { op, operand, range } => Value::Unary {
            op: *op,
            operand: Box::new(normalize_predicate(operand, bindings)),
            range: *range,
        },
        Value::Binary { op, lhs, rhs, range } => {
            let mut lhs = normalize_predicate(lhs, bindings);
            let mut rhs = normalize_predicate(rhs, bindings);
            let (op, negate) = match op {
                BinOp::Ne => (BinOp::Eq, true),
                BinOp::Ge => (BinOp::Lt, true),
                BinOp::Gt => {
                    std::mem::swap(&mut lhs, &mut rhs);
                    (BinOp::Lt, false)
                }
                BinOp::Le => {
                    std::mem::swap(&mut lhs, &mut rhs);
                    (BinOp::Lt, true)
                }
                op => (*op, false),
            };
            if op == BinOp::Eq && predicate_key(&lhs) > predicate_key(&rhs) {
                std::mem::swap(&mut lhs, &mut rhs);
            }
            let comparison = Value::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                range: *range,
            };
            if negate {
                Value::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(comparison),
                    range: *range,
                }
            } else {
                comparison
            }
        }
        Value::Index { target, index, range } => Value::Index {
            target: Box::new(normalize_predicate(target, bindings)),
            index: Box::new(normalize_predicate(index, bindings)),
            range: *range,
        },
        _ => value.clone(),
    }
}

fn equality_atom(value: &Value) -> Option<(String, Value)> {
    let Value::Binary {
        op: BinOp::Eq, lhs, rhs, ..
    } = value
    else {
        return None;
    };
    for (subject, literal) in [(lhs, rhs), (rhs, lhs)] {
        if matches!(literal.as_ref(), Value::Str(_) | Value::Num(_) | Value::Bool(_)) {
            return Some((predicate_key(subject), (**literal).clone()));
        }
    }
    None
}

fn predicate(value: &Value, atoms: &mut Vec<PredicateAtom>) -> Predicate {
    match value {
        Value::Bool(value) => Predicate::Constant(*value),
        Value::Unary {
            op: UnaryOp::Not,
            operand,
            ..
        } => Predicate::Not(Box::new(predicate(operand, atoms))),
        Value::Binary {
            op: BinOp::And,
            lhs,
            rhs,
            ..
        } => Predicate::And(Box::new(predicate(lhs, atoms)), Box::new(predicate(rhs, atoms))),
        Value::Binary {
            op: BinOp::Or, lhs, rhs, ..
        } => Predicate::Or(Box::new(predicate(lhs, atoms)), Box::new(predicate(rhs, atoms))),
        _ => {
            // binding identities are stable, independent dynamic calls retain their source locations
            let key = predicate_key(value);
            let index = atoms.iter().position(|atom| atom.key == key).unwrap_or_else(|| {
                atoms.push(PredicateAtom {
                    key,
                    equality: equality_atom(value),
                });
                atoms.len() - 1
            });
            Predicate::Atom(index)
        }
    }
}
fn evaluate(predicate: &Predicate, bits: usize) -> bool {
    match predicate {
        Predicate::Constant(value) => *value,
        Predicate::Atom(index) => bits & (1 << index) != 0,
        Predicate::Not(inner) => !evaluate(inner, bits),
        Predicate::And(a, b) => evaluate(a, bits) && evaluate(b, bits),
        Predicate::Or(a, b) => evaluate(a, bits) || evaluate(b, bits),
    }
}
fn disjoint(a: &Value, b: &Value, bindings: &[Binding]) -> bool {
    let mut atoms = Vec::new();
    let a = predicate(&normalize_predicate(a, bindings), &mut atoms);
    let b = predicate(&normalize_predicate(b, bindings), &mut atoms);
    if atoms.len() > 12 {
        return false;
    }
    let mut incompatible = Vec::new();
    for (i, left) in atoms.iter().enumerate() {
        for (j, right) in atoms.iter().enumerate().skip(i + 1) {
            if let (Some((left_subject, left_value)), Some((right_subject, right_value))) = (&left.equality, &right.equality)
                && left_subject == right_subject
                && !same_value(left_value, right_value)
            {
                incompatible.push((i, j));
            }
        }
    }
    (0..(1usize << atoms.len())).all(|bits| {
        incompatible.iter().any(|(i, j)| bits & (1 << i) != 0 && bits & (1 << j) != 0)
            || !evaluate(&a, bits)
            || !evaluate(&b, bits)
    })
}

#[derive(Clone)]
struct RuleBindings {
    range: SrcRange,
    values: Rc<BTreeMap<String, Vec<ElementId>>>,
}

impl RuleBindings {
    fn lookup<'a>(scopes: impl Iterator<Item = &'a Self>, name: &str, range: SrcRange) -> Result<Option<ElementId>> {
        for scope in scopes {
            if scope.range.source == range.source
                && range.start >= scope.range.start
                && range.end <= scope.range.end
                && let Some(values) = scope.values.get(name)
            {
                return match values.as_slice() {
                    [id] => Ok(Some(*id)),
                    _ => Err(error(
                        range,
                        format!("rule reference `{name}` requires a single captured element"),
                    )),
                };
            }
        }
        Ok(None)
    }
}

impl Modeler {
    fn apply_rules(&mut self, rules: &[ast::RewriteRule]) {
        if rules.is_empty() {
            return;
        }
        self.lower_ports();
        let mut applications = Vec::new();
        let mut removed = BTreeSet::new();
        for rule in rules {
            if let ast::RuleAction::Update(name, ..) = &rule.action
                && !rule.pattern.declares(name, true)
            {
                self.errors
                    .extend(error(rule.range, format!("unknown matched vertex `{name}`")));
                continue;
            }
            let matches = match self.rule_matches(&rule.pattern) {
                Ok(matches) => matches,
                Err(diags) => {
                    self.errors.extend(diags);
                    continue;
                }
            };
            if let ast::RuleAction::Remove(kind, name) = &rule.action {
                let bound = match kind {
                    ast::Removal::Path => rule.pattern.names_path(name),
                    ast::Removal::Vertex => rule.pattern.declares(name, true),
                    ast::Removal::Edge => rule.pattern.declares(name, false),
                };
                if !bound {
                    self.errors
                        .extend(error(rule.range, format!("unknown removal capture `{name}`")));
                } else if self.errors.is_empty() {
                    removed.extend(matches.into_iter().filter_map(|mut m| m.remove(name)).flatten());
                }
                continue;
            }
            applications.push((rule, matches));
        }
        let mut assignments = HashSet::new();
        for (rule, matches) in applications {
            for values in matches {
                let scope = RuleBindings {
                    range: rule.range,
                    values: Rc::new(values),
                };
                self.rule_scope = Some(scope.clone());
                match &rule.action {
                    ast::RuleAction::Remove(..) => unreachable!(),
                    ast::RuleAction::Add(path) => {
                        let before = (
                            self.model.vertices.len(),
                            self.model.edges.len(),
                            self.model.splits.len(),
                            self.model.joins.len(),
                        );
                        for raw in self.paths(path, None) {
                            if let Some(path) = self.lower_path(raw) {
                                self.model.paths.push(path);
                            }
                        }
                        for id in (before.0..self.model.vertices.len())
                            .map(|i| ElementId::Vertex(VertexId(i)))
                            .chain((before.1..self.model.edges.len()).map(|i| ElementId::Edge(EdgeId(i))))
                            .chain((before.2..self.model.splits.len()).map(|i| ElementId::Split(SplitId(i))))
                            .chain((before.3..self.model.joins.len()).map(|i| ElementId::Join(JoinId(i))))
                        {
                            self.rule_fields.entry(id).or_default().push(scope.clone());
                        }
                    }
                    ast::RuleAction::Update(name, props, fields) => {
                        let mut visited = HashSet::new();
                        for &id in scope.values.get(name).into_iter().flatten() {
                            if !visited.insert(id) {
                                continue;
                            }
                            self.rule_fields.entry(id).or_default().push(scope.clone());
                            for (property, additions) in [(true, props), (false, fields)] {
                                if additions.is_empty() {
                                    continue;
                                }
                                let mut attrs = self.fields.remove(&(id, property)).unwrap_or_default();
                                for attr in additions {
                                    if property && !assignments.insert((id, attr.key.clone())) {
                                        self.errors.extend(error(
                                            attr.range,
                                            format!("multiple rewrite assignments to property `{}`", attr.key),
                                        ));
                                        continue;
                                    }
                                    if let Some(i) = attrs.iter().position(|a| a.key == attr.key) {
                                        if !property {
                                            self.errors.extend(error(
                                                attr.range,
                                                format!("rule cannot overwrite field `{}`", attr.key),
                                            ));
                                            continue;
                                        }
                                        attrs.remove(i);
                                    }
                                    self.defaults.remove(&Slot {
                                        owner: id,
                                        property,
                                        path: vec![attr.key.clone()],
                                    });
                                    attrs.push(attr.clone());
                                }
                                self.fields(id, property, &attrs);
                            }
                        }
                    }
                }
                self.rule_scope = None;
            }
            let lowered: Vec<_> = self.slots.drain().collect();
            self.retired.extend(lowered);
        }
        if self.errors.is_empty() {
            self.remove_elements(removed);
        }
    }
}

// One edge that asks, with the names its values go by.
struct Request {
    edge: EdgeId,
    target: VertexId,
    // the key its values are kept under on the vertex that asks
    key: String,
    guarded: bool,
    // the names that stand for the vertex that asks and the one that is asked, in what is written for them
    asker: String,
    asked: String,
    // the properties the target states and what it is asked with, for a step that lists its targets
    stated: Vec<String>,
    parameters: Vec<(String, Option<&'static str>, bool)>,
    range: SrcRange,
}

// runs on an expression and everything inside it, innermost first
fn each_expr(expr: &mut ast::Expr, run: &mut dyn FnMut(&mut ast::Expr)) {
    match &mut expr.kind {
        ExprKind::Port(port) => {
            if let ast::PortDirection::Give(value) = &mut port.direction {
                each_expr(value, run);
            }
        }
        ExprKind::GraphRef { target, .. } | ExprKind::GraphMember { target, .. } => each_expr(target, run),
        ExprKind::Template(parts) => {
            for part in parts {
                if let ast::TemplatePart::Ref { expr, .. } = part {
                    each_expr(expr, run);
                }
            }
        }
        ExprKind::Array(items) | ExprKind::Func { args: items, .. } => {
            for item in items {
                each_expr(item, run);
            }
        }
        ExprKind::Object(items) => {
            for item in items {
                match item {
                    ast::ObjectItem::Attr(attr) => each_expr(&mut attr.value, run),
                    ast::ObjectItem::Spread(value) => each_expr(value, run),
                }
            }
        }
        ExprKind::Index { target, index }
        | ExprKind::Place {
            place: target,
            value: index,
        } => {
            each_expr(target, run);
            each_expr(index, run);
        }
        ExprKind::Slice { target, start, end } => {
            each_expr(target, run);
            for bound in [start, end].into_iter().flatten() {
                each_expr(bound, run);
            }
        }
        ExprKind::Spread(value) | ExprKind::Unary { operand: value, .. } => each_expr(value, run),
        ExprKind::For {
            collection,
            key,
            body,
            cond,
            ..
        } => {
            each_expr(collection, run);
            each_expr(body, run);
            for part in [key, cond].into_iter().flatten() {
                each_expr(part, run);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            each_expr(lhs, run);
            each_expr(rhs, run);
        }
        ExprKind::Cond { cond, then, otherwise } => {
            each_expr(cond, run);
            each_expr(then, run);
            each_expr(otherwise, run);
        }
        _ => {}
    }
    run(expr);
}

fn read(path: &[&str], range: SrcRange) -> ast::Expr {
    let path = path.iter().map(|key| (*key).to_owned()).collect();
    ast::Expr::new(ExprKind::Ref { path }, range)
}

// a list of one value when a condition holds, and an empty one when it does not
fn when(cond: ast::Expr, value: ast::Expr, range: SrcRange) -> ast::Expr {
    let kind = ExprKind::Cond {
        cond: Box::new(cond),
        then: Box::new(ast::Expr::new(ExprKind::Array(vec![value]), range)),
        otherwise: Box::new(ast::Expr::new(ExprKind::Array(Vec::new()), range)),
    };
    ast::Expr::new(kind, range)
}

impl Modeler {
    // The vertex that keeps what it holds through a run, when an element is inside a graph it holds.
    fn keeper(&self, element: ElementId) -> Option<VertexId> {
        let mut around = self.model.containers.get(&element).copied().or(self.container);
        while let Some(vertex) = around {
            if self.model.vertices[vertex.0].def.container().is_some_and(|held| held.keeps()) {
                return Some(vertex);
            }
            around = self.model.containers.get(&ElementId::Vertex(vertex)).copied();
        }
        None
    }

    // A step that a keeping vertex answers is given what the vertex's graphs say about its action.
    // Each edge that accepts the action offers a guard, what it changes and what it answers, written
    // onto the step in the step's own terms. The environment picks the offer the keeper's state
    // allows when the step is arrived at, and the step's answer is what it is told.
    fn serves(&mut self) {
        let mut steps = Vec::new();
        for (index, vertex) in self.model.vertices.iter().enumerate() {
            if let Some(words) = vertex.def.detail::<crate::ext::Serving>().copied() {
                steps.push((VertexId(index), words));
            }
        }
        let mut timers = BTreeSet::new();
        for (step, words) in steps {
            let owner = ElementId::Vertex(step);
            let props = self.fields.get(&(owner, true)).cloned().unwrap_or_default();
            let Some(of) = props.iter().find(|attr| attr.key == words.of) else {
                continue;
            };
            let holder = match &of.value.kind {
                ExprKind::Ref { path } if path.len() == 1 => match self.model.names.get(&path[0]) {
                    Some(ElementId::Vertex(holder)) => Some(*holder),
                    _ => None,
                },
                _ => None,
            };
            let Some(holder) =
                holder.filter(|holder| self.model.vertices[holder.0].def.container().is_some_and(|held| held.keeps()))
            else {
                continue;
            };
            // the name is the step's own, or the one its kind states for every step of the kind
            let slot = Slot {
                owner,
                property: true,
                path: vec![words.action.to_owned()],
            };
            let stated = match self.defaults.get(&slot) {
                Some(Value::Str(name)) => Some(name.clone()),
                Some(_) => None,
                None => match props
                    .iter()
                    .find(|attr| attr.key == words.action)
                    .map(|attr| &attr.value.kind)
                {
                    Some(ExprKind::Str(name)) => Some(name.clone()),
                    _ => None,
                },
            };
            let action = match stated {
                Some(name) => name,
                None => {
                    let what = format!(
                        "a step a `{}` answers states its `{}` as text that does not change",
                        self.model.vertices[holder.0].kind, words.action
                    );
                    self.errors.extend(error(of.range, what));
                    continue;
                }
            };
            // what the keeper holds by name: its fields and the graphs it is made of
            let mut held: BTreeSet<String> = (self.fields.get(&(ElementId::Vertex(holder), false)).into_iter().flatten())
                .map(|attr| attr.key.clone())
                .collect();
            let fields = held.clone();
            let members: Vec<VertexId> = (self.model.containers.iter())
                .filter(|(element, around)| **around == holder && matches!(element, ElementId::Vertex(_)))
                .filter_map(|(element, _)| element.vertex())
                .collect();
            let clocks: BTreeMap<_, _> = members
                .iter()
                .filter_map(|id| {
                    let v = &self.model.vertices[id.0];
                    v.def.detail::<crate::ObjectComparison>()?;
                    Some((v.name.clone()?, vec![ElementId::Vertex(*id)]))
                })
                .collect();
            if let Some(guard) = props.iter().find(|attr| attr.key == "guard") {
                self.rule_fields.entry(owner).or_default().push(RuleBindings {
                    range: guard.range,
                    values: Rc::new(clocks.clone()),
                });
            }
            held.extend(members.iter().filter_map(|member| self.model.vertices[member.0].name.clone()));
            let mut offered: Vec<EdgeId> = (self.served.keys().copied())
                .filter(|edge| {
                    self.model.edges[edge.0].kind == action
                        && (self.model.containers.get(&ElementId::Edge(*edge))).is_some_and(|member| members.contains(member))
                })
                .collect();
            offered.sort();
            let Some(first) = offered.first().map(|edge| self.model.edges[edge.0].range) else {
                let what = format!(
                    "no graph of `{}` accepts `{action}`, so nothing answers this step",
                    self.model.label(holder)
                );
                self.errors.extend(error(of.range, what));
                continue;
            };
            let (asker, keeper) = (format!("serves {}", step.0), format!("keeper {}", step.0));
            let named = |this: &Self, state: ElementId| match state {
                ElementId::Vertex(state) => {
                    (this.model.vertices[state.0].name.clone()).unwrap_or_else(|| format!("state {}", state.0))
                }
                _ => String::new(),
            };
            let text = |value: &str, range| ast::Expr::new(ExprKind::Str(value.to_owned()), range);
            let entry = |key: &str, value: ast::Expr| {
                let range = value.range;
                ast::ObjectItem::Attr(ast::Attr {
                    key: key.to_owned(),
                    value,
                    range,
                })
            };
            // a call can be refused when an edge guards or refuses, or when the graph has another state to be in
            let moves = (self.served.keys())
                .filter(|edge| {
                    (self.model.containers.get(&ElementId::Edge(**edge))).is_some_and(|member| members.contains(member))
                })
                .any(|edge| self.model.edges[edge.0].source != self.model.edges[edge.0].target);
            let mut fails = moves;
            let mut offers = Vec::new();
            // how long an answer takes is said by the edge that gives it, or once by the keeper for every answer
            let throughout = (self.fields.get(&(ElementId::Vertex(holder), true)).into_iter().flatten())
                .find(|attr| attr.key == words.lasts)
                .map(|attr| attr.value.clone());
            let mut timed = throughout.is_some();
            if let Some(throughout) = &throughout {
                let scope = RuleBindings {
                    range: throughout.range,
                    values: Rc::new(BTreeMap::from([
                        (asker.clone(), vec![owner]),
                        (keeper.clone(), vec![ElementId::Vertex(holder)]),
                    ])),
                };
                self.rule_fields.entry(owner).or_default().push(scope);
            }
            for edge in offered {
                let range = self.model.edges[edge.0].range;
                let (mut guard, body) = self.served[&edge].clone();
                // clock guards schedule the call, record guards check the request
                if let Some(test) = &mut guard {
                    let mut timed = false;
                    each_expr(test, &mut |expr| {
                        if let ExprKind::Ref { path } = &expr.kind
                            && clocks.contains_key(&path[0])
                        {
                            timed = true;
                        }
                    });
                    if timed {
                        let props = self.fields.entry((ElementId::Edge(edge), true)).or_default();
                        if !props.iter().any(|attr| attr.key == "guard") {
                            props.push(ast::Attr {
                                key: "guard".into(),
                                range: test.range,
                                value: test.clone(),
                            });
                        }
                        guard = None;
                    }
                }
                // the names that stand for the step and the keeper hold wherever the edge is written
                let mut written = range;
                for part in guard
                    .iter()
                    .map(|guard| guard.range)
                    .chain(body.iter().map(|attr| attr.range))
                {
                    written.start = written.start.min(part.start);
                    written.end = written.end.max(part.end);
                }
                let scope = RuleBindings {
                    range: written,
                    values: Rc::new(BTreeMap::from([
                        (asker.clone(), vec![owner]),
                        (keeper.clone(), vec![ElementId::Vertex(holder)]),
                    ])),
                };
                self.rule_fields.entry(owner).or_default().push(scope);
                // a name of the action is what the step is asked with, and a name the keeper holds is the keeper's
                let mut own = |expr: &mut ast::Expr| {
                    each_expr(expr, &mut |expr| {
                        if let ExprKind::Ref { path } = &mut expr.kind {
                            if path[0] == action {
                                path.splice(0..1, [asker.clone(), words.takes.to_owned()]);
                            } else if held.contains(&path[0]) {
                                path.insert(0, keeper.clone());
                            }
                        }
                    });
                };
                let (mut reply, mut refusal, mut writes) = (None, None, Vec::new());
                let mut lasting = throughout.clone();
                if let Some(lasting) = &mut lasting {
                    own(lasting);
                }
                for attr in body {
                    let named = key_range(&attr);
                    let mut value = attr.value;
                    match value.kind {
                        ExprKind::Place { place, value: given } => {
                            // the place as the keys that lead to it, the keeper's field first
                            let mut keys = Vec::new();
                            let mut at = *place;
                            let head = loop {
                                match at.kind {
                                    ExprKind::Index { target, index } => {
                                        keys.push(*index);
                                        at = *target;
                                    }
                                    ExprKind::Ref { path } => break path,
                                    _ => break Vec::new(),
                                }
                            };
                            if head.first().is_none_or(|name| !held.contains(name) || name == &action) {
                                let what = format!("a change is made to something `{}` holds", self.model.label(holder));
                                self.errors.extend(error(attr.range, what));
                                continue;
                            }
                            keys.extend(head.iter().rev().map(|key| text(key, attr.range)));
                            keys.reverse();
                            let mut given = *given;
                            own(&mut given);
                            keys.iter_mut().skip(head.len()).for_each(&mut own);
                            let path = ast::Expr::new(ExprKind::Array(keys), attr.range);
                            writes.push(ast::Expr::new(ExprKind::Array(vec![path, given]), attr.range));
                        }
                        _ if attr.key == words.reply => {
                            own(&mut value);
                            reply = Some(value);
                        }
                        _ if attr.key == words.error => {
                            own(&mut value);
                            refusal = Some(value);
                        }
                        _ if attr.key == words.lasts => {
                            own(&mut value);
                            lasting = Some(value);
                            timed = true;
                        }
                        // a field the keeper holds, named whole, is given a new value
                        _ if fields.contains(&attr.key) => {
                            own(&mut value);
                            let path = ast::Expr::new(ExprKind::Array(vec![text(&attr.key, named)]), named);
                            writes.push(ast::Expr::new(ExprKind::Array(vec![path, value]), attr.range));
                        }
                        _ => {
                            let what = format!(
                                "an edge that accepts a call states `{}`, `{}` and what it changes of what `{}` holds, as in `stock[item].count: 3`",
                                words.reply,
                                words.error,
                                self.model.label(holder)
                            );
                            self.errors.extend(error(named, what));
                        }
                    }
                }
                let null = || ast::Expr::new(ExprKind::Null, range);
                let flag = |value: bool| ast::Expr::new(ExprKind::Bool(value), range);
                // an edge that only says what went wrong refuses the call when it is taken
                let refuses = reply.is_none() && writes.is_empty() && refusal.is_some();
                fails |= refuses || guard.is_some();
                let edge = &self.model.edges[edge.0];
                let place = |taken: bool, reply: ast::Expr, refusal: ast::Expr, writes: Vec<ast::Expr>| {
                    let member = (self.model.containers.get(&edge.source))
                        .and_then(|member| self.model.vertices[member.0].name.clone())
                        .unwrap_or_default();
                    ast::Expr::new(
                        ExprKind::Object(vec![
                            entry("member", text(&member, range)),
                            entry("from", text(&named(self, edge.source), range)),
                            entry("to", text(&named(self, edge.target), range)),
                            entry("taken", flag(taken)),
                            entry("refuses", flag(refuses)),
                            entry("reply", reply),
                            entry("error", refusal),
                            entry("writes", ast::Expr::new(ExprKind::Array(writes), range)),
                            entry(words.lasts, lasting.clone().unwrap_or_else(null)),
                        ]),
                        range,
                    )
                };
                let offer = match guard {
                    None => place(true, reply.unwrap_or_else(null), refusal.unwrap_or_else(null), writes),
                    Some(mut guard) => {
                        own(&mut guard);
                        let (taken, passed) = match refuses {
                            true => (
                                place(true, null(), refusal.unwrap_or_else(null), Vec::new()),
                                place(false, null(), null(), Vec::new()),
                            ),
                            false => (
                                place(true, reply.unwrap_or_else(null), null(), writes),
                                place(false, null(), refusal.unwrap_or_else(null), Vec::new()),
                            ),
                        };
                        let kind = ExprKind::Cond {
                            cond: Box::new(guard),
                            then: Box::new(taken),
                            otherwise: Box::new(passed),
                        };
                        ast::Expr::new(kind, range)
                    }
                };
                offers.push(offer);
            }
            // the offers are kept on the step, and what the step answers is what it is told of them
            let slot = |key: &str| Slot {
                owner,
                property: false,
                path: vec![key.to_owned()],
            };
            let mut attrs = self.fields.remove(&(owner, false)).unwrap_or_default();
            // an answer that can be a refusal is kept whole, so what it gives and what went wrong are one answer
            let answer = match fails {
                true => vec![asker.as_str(), words.keeps.0, words.told],
                false => vec!["context", words.told],
            };
            for gives in [words.gives.0, words.gives.1] {
                let written = attrs.iter().position(|attr| attr.key == gives);
                if self.defaults.remove(&slot(gives)).is_none()
                    && let Some(at) = written
                {
                    let what = format!("`{}` answers this step, so it states no `{gives}`", self.model.label(holder));
                    self.errors.extend(error(key_range(&attrs[at]), what));
                }
                attrs.retain(|attr| attr.key != gives);
                if gives == words.gives.1 && !fails {
                    continue;
                }
                let mut path = answer.clone();
                path.push(gives);
                attrs.push(ast::Attr {
                    key: gives.to_owned(),
                    value: read(&path, first),
                    range: first,
                });
            }
            // a step that says how long it takes keeps its own word, and any other takes as long as its answer did
            if timed && self.defaults.remove(&slot(words.lasts)).is_some() {
                attrs.retain(|attr| attr.key != words.lasts);
            }
            if timed && !attrs.iter().any(|attr| attr.key == words.lasts) {
                attrs.push(ast::Attr {
                    key: words.lasts.to_owned(),
                    value: read(&["context", words.told, words.lasts], first),
                    range: first,
                });
            }
            let mut kept = vec![ast::Attr {
                key: words.keeps.1.to_owned(),
                value: ast::Expr::new(ExprKind::Array(offers), first),
                range: first,
            }];
            if fails {
                kept.push(ast::Attr {
                    key: words.told.to_owned(),
                    value: read(&["context", words.told], first),
                    range: first,
                });
            }
            self.defaults.remove(&slot(words.keeps.0));
            match attrs.iter_mut().find(|attr| attr.key == words.keeps.0) {
                Some(local) => match &mut local.value.kind {
                    ExprKind::Object(items) => items.extend(kept.into_iter().map(ast::ObjectItem::Attr)),
                    _ => self.errors.extend(error(
                        local.range,
                        format!("`{}` is written as an object here", words.keeps.0),
                    )),
                },
                None => attrs.push(ast::Attr {
                    key: words.keeps.0.to_owned(),
                    value: ast::Expr::new(ExprKind::Object(kept.into_iter().map(ast::ObjectItem::Attr).collect()), first),
                    range: first,
                }),
            }
            self.fields.insert((owner, false), attrs);
            timers.insert((holder, words.lasts));
        }
        // the keeper's word on how long an answer takes now stands on each step, in the step's terms
        for (holder, lasts) in timers {
            if let Some(props) = self.fields.get_mut(&(ElementId::Vertex(holder), true)) {
                props.retain(|attr| attr.key != lasts);
            }
        }
    }

    // An edge of a kind that asks is written out as values. The vertex that asks keeps what names each
    // request, whether it is made and what it asks with, and its output holds the requests. The vertex
    // that is asked is given what was asked, and a read of the exchange is the list it stands for. So
    // every consumer of the model meets values it already knows and nothing about asking.
    fn asks(&mut self) {
        let mut asking: BTreeMap<VertexId, (crate::ext::Asking, Vec<Request>)> = BTreeMap::new();
        for (index, edge) in self.model.edges.iter().enumerate() {
            let Some(words) = edge.def.detail::<crate::ext::Asking>().copied() else {
                continue;
            };
            let source = match edge.source {
                ElementId::Vertex(vertex) => Some(vertex),
                ElementId::Split(split) => {
                    let split = &self.model.splits[split.0];
                    if split.def.derives(kinds::Each) {
                        self.errors.extend(error(
                            edge.range,
                            format!("a `{}` edge cannot leave an `each` split", edge.kind),
                        ));
                        continue;
                    }
                    split.source.vertex()
                }
                _ => None,
            };
            let (Some(source), ElementId::Vertex(target)) = (source, edge.target) else {
                self.errors
                    .extend(error(edge.range, format!("a `{}` edge joins two vertices", edge.kind)));
                continue;
            };
            if let Some(why) = (words.fits)(&self.model.vertices[source.0].def, &self.model.vertices[target.0].def) {
                self.errors.extend(error(edge.range, why));
                continue;
            }
            let requests = &mut asking.entry(source).or_insert_with(|| (words, Vec::new())).1;
            let named = self.model.vertices[target.0].name.clone();
            let mut key = named.unwrap_or_else(|| format!("request_{}", requests.len() + 1));
            if requests.iter().any(|request| request.key == key) {
                key = format!("{key}_{}", requests.len() + 1);
            }
            requests.push(Request {
                edge: EdgeId(index),
                target,
                key,
                guarded: false,
                asker: format!("asks {index}"),
                asked: format!("asked {index}"),
                stated: Vec::new(),
                parameters: Vec::new(),
                range: edge.range,
            });
        }
        if asking.is_empty() {
            return;
        }
        let slot = |owner: ElementId, key: &str| Slot {
            owner,
            property: false,
            path: vec![key.to_owned()],
        };
        for (source, (words, requests)) in &mut asking {
            let owner = ElementId::Vertex(*source);
            let mut attrs = self.fields.remove(&(owner, false)).unwrap_or_default();
            let mut kept = Vec::new();
            let mut items = Vec::new();
            let mut written = (attrs.iter().position(|attr| attr.key == words.gives)).map(|at| attrs.remove(at).value);
            if self.defaults.remove(&slot(owner, words.gives)).is_some() {
                written = None;
            }
            // What a request reads of the output of the step that asks is read before the output is whole.
            // A part the author wrote is kept by its key and read from there, by the output as well.
            let mut early = Vec::new();
            let mut refused = Vec::new();
            for request in requests.iter_mut() {
                let range = request.range;
                let scope = RuleBindings {
                    range,
                    values: Rc::new(BTreeMap::from([
                        (request.asker.clone(), vec![owner]),
                        (request.asked.clone(), vec![ElementId::Vertex(request.target)]),
                    ])),
                };
                let edge = ElementId::Edge(request.edge);
                let target = ElementId::Vertex(request.target);
                for element in [owner, target, edge] {
                    self.rule_fields.entry(element).or_default().push(scope.clone());
                }
                // what the target is asked with is worked out where it is asked for
                let mut given = self.fields.remove(&(target, false)).unwrap_or_default();
                let mut asked_with = match given.iter().position(|attr| attr.key == words.takes.0) {
                    Some(at) if !self.defaults.contains_key(&slot(target, words.takes.0)) => given.remove(at).value,
                    Some(at) => {
                        given.remove(at);
                        ast::Expr::new(ExprKind::Object(Vec::new()), range)
                    }
                    None => ast::Expr::new(ExprKind::Object(Vec::new()), range),
                };
                let (stated, parameters) = self.asked_shape(request.target, &asked_with);
                (request.stated, request.parameters) = (stated, parameters);
                let (key, asker, asked) = (request.key.as_str(), request.asker.as_str(), request.asked.as_str());
                each_expr(&mut asked_with, &mut |expr| {
                    if let ExprKind::Ref { path } = &mut expr.kind
                        && path[0] == "self"
                    {
                        path[0] = asked.to_owned();
                        expr.range = range;
                    }
                });
                let mut own = |expr: &mut ast::Expr, reader: ElementId, this: &Self| {
                    let ExprKind::Ref { path } = &mut expr.kind else { return };
                    let reads = match path[0].as_str() {
                        "self" | "source" => reader == edge,
                        name => matches!(this.named_cursor(name, Some(reader)), Some(Cursor::Element(found)) if found == owner),
                    };
                    if !reads || path.get(1).map(String::as_str) != Some(words.gives) {
                        return;
                    }
                    let part = match (&mut written, path.get(2)) {
                        (
                            Some(ast::Expr {
                                kind: ExprKind::Object(entries),
                                ..
                            }),
                            Some(key),
                        ) => entries.iter_mut().find_map(|entry| match entry {
                            ast::ObjectItem::Attr(attr) if &attr.key == key => Some(attr),
                            _ => None,
                        }),
                        _ => None,
                    };
                    let Some(part) = part else {
                        refused.push(expr.range);
                        return;
                    };
                    let kept = read(&["self", "local", &part.key], part.range);
                    if !early.iter().any(|attr: &ast::Attr| attr.key == part.key) {
                        early.push(ast::Attr {
                            key: part.key.clone(),
                            value: std::mem::replace(&mut part.value, kept),
                            range: part.range,
                        });
                    }
                    path.splice(0..2, ["self".to_owned(), "local".to_owned()]);
                };
                each_expr(&mut asked_with, &mut |expr| own(expr, target, self));
                self.defaults.remove(&slot(target, words.takes.0));
                given.push(ast::Attr {
                    key: words.takes.0.to_owned(),
                    value: read(&[asker, "local", key, "arguments"], range),
                    range,
                });
                self.fields(target, false, &given);
                // and so is whether it is asked for at all
                let mut props = self.fields.remove(&(edge, true)).unwrap_or_default();
                if let Some(weight) = props.iter().find(|attr| attr.key == "weight") {
                    let what = format!(
                        "a `{}` edge is taken on a guard, so draw the chance on the step that asks and guard on it",
                        self.model.edges[request.edge.0].kind
                    );
                    self.errors.extend(error(weight.range, what));
                }
                let mut entries = vec![("id", (words.id)(range))];
                if let Some(at) = props.iter().position(|attr| attr.key == "guard") {
                    let mut guard = props.remove(at).value;
                    each_expr(&mut guard, &mut |expr| own(expr, edge, self));
                    each_expr(&mut guard, &mut |expr| {
                        if let ExprKind::Ref { path } = &mut expr.kind
                            && path[0] == "source"
                        {
                            path[0] = "self".to_owned();
                        }
                    });
                    entries.push(("called", guard));
                    props.push(ast::Attr {
                        key: "guard".to_owned(),
                        value: read(&[asker, "local", key, "called"], range),
                        range,
                    });
                    request.guarded = true;
                }
                self.fields(edge, true, &props);
                entries.push(("arguments", asked_with));
                let entries = (entries.into_iter())
                    .map(|(key, value)| {
                        ast::ObjectItem::Attr(ast::Attr {
                            key: key.to_owned(),
                            value,
                            range,
                        })
                    })
                    .collect();
                kept.push(ast::Attr {
                    key: key.to_owned(),
                    value: ast::Expr::new(ExprKind::Object(entries), range),
                    range,
                });
                let written = (words.request)(&crate::ext::Asked {
                    id: read(&["self", "local", key, "id"], range),
                    target: read(&[asked], range),
                    value: read(&["self", "local", key, "arguments"], range),
                    failed: None,
                    range,
                });
                if request.guarded {
                    let calls = format!("{key}_calls");
                    kept.push(ast::Attr {
                        key: calls.clone(),
                        value: when(read(&["self", "local", key, "called"], range), written, range),
                        range,
                    });
                    let spread = ExprKind::Spread(Box::new(read(&["self", "local", &calls], range)));
                    items.push(ast::Expr::new(spread, range));
                } else {
                    items.push(written);
                }
            }
            let range = requests[0].range;
            for range in refused {
                let what = "a request is part of the output of the step that asks, so it reads only a part of that output the step writes by name";
                self.errors.extend(error(range, what));
            }
            early.append(&mut kept);
            let kept = early;
            attrs.push(ast::Attr {
                key: words.gives.to_owned(),
                value: (words.output)(written, items, range),
                range,
            });
            self.keep(&mut attrs, kept, owner, range);
            self.fields(owner, false, &attrs);
        }
        // a step that follows one that was asked and opens nothing itself carries the exchange on
        let mut carried = Vec::new();
        for (source, (words, requests)) in &asking {
            for request in requests {
                let after = (self.model.edges.iter())
                    .filter(|edge| {
                        edge.source == ElementId::Vertex(request.target) && edge.def.detail::<crate::ext::Asking>().is_none()
                    })
                    .map(|edge| edge.target);
                let joined = (self.model.joins.iter())
                    .filter(|join| {
                        (join.inputs.iter()).any(|input| self.model.edges[input.0].target == ElementId::Vertex(request.target))
                    })
                    .map(|join| join.target);
                for next in after.chain(joined).filter_map(|next| next.vertex()) {
                    let opens = slot(ElementId::Vertex(next), words.opens);
                    if (words.continues)(&self.model.vertices[next.0].def)
                        && self.defaults.contains_key(&opens)
                        && !carried.iter().any(|(vertex, _)| *vertex == next)
                    {
                        carried.push((next, *source));
                    }
                }
            }
        }
        // every step of one exchange lists every target the exchange may ask for, as each call of a
        // conversation is handed the same list
        let opened = |mut step: VertexId| {
            let mut seen = vec![step];
            while let Some((_, source)) = carried.iter().find(|(next, _)| *next == step) {
                if seen.contains(source) {
                    break;
                }
                step = *source;
                seen.push(step);
            }
            step
        };
        let steps: BTreeSet<VertexId> = (asking.keys().copied())
            .chain(carried.iter().map(|(next, _)| *next))
            .collect();
        let mut listed = Vec::new();
        for step in steps {
            let first = opened(step);
            let Some(listing) = asking.get(&first).and_then(|(words, _)| words.lists) else {
                continue;
            };
            let all: Vec<&Request> = (asking.iter())
                .filter(|(source, _)| opened(**source) == first)
                .flat_map(|(_, (_, requests))| requests.iter())
                .collect();
            listed.push((step, listing, all));
        }
        for (next, source) in carried.clone() {
            let (words, requests) = &asking[&source];
            let owner = ElementId::Vertex(next);
            let range = requests[0].range;
            let mut attrs = self.fields.remove(&(owner, false)).unwrap_or_default();
            attrs.retain(|attr| attr.key != words.opens);
            self.defaults.remove(&slot(owner, words.opens));
            let mut kept = Vec::new();
            let value = self.told(owner, source, words, requests, &mut kept);
            attrs.push(ast::Attr {
                key: words.opens.to_owned(),
                value,
                range,
            });
            self.keep(&mut attrs, kept, owner, range);
            self.fields(owner, false, &attrs);
        }
        for (step, listing, requests) in listed {
            let owner = ElementId::Vertex(step);
            let range = requests[0].range;
            let mut attrs = self.fields.remove(&(owner, false)).unwrap_or_default();
            self.list(&mut attrs, owner, listing, &requests, range);
            self.fields(owner, false, &attrs);
        }
        // a read of the exchange by its name is the list it stands for
        let owners: Vec<_> = self.fields.keys().copied().collect();
        for (owner, property) in owners {
            let mut attrs = self.fields.remove(&(owner, property)).unwrap_or_default();
            let mut kept = Vec::new();
            let mut failed = Vec::new();
            for attr in &mut attrs {
                let mut read = false;
                each_expr(&mut attr.value, &mut |expr| {
                    // a list spread into the list around it is its items
                    if let ExprKind::Array(items) = &mut expr.kind
                        && read
                    {
                        let spread = std::mem::take(items);
                        for item in spread {
                            match item.kind {
                                ExprKind::Spread(inner) if matches!(inner.kind, ExprKind::Array(_)) => {
                                    let ExprKind::Array(inner) = inner.kind else { unreachable!() };
                                    items.extend(inner);
                                }
                                _ => items.push(item),
                            }
                        }
                        return;
                    }
                    let ExprKind::Ref { path } = &expr.kind else { return };
                    if path.len() < 2 {
                        return;
                    }
                    let source = match path[0].as_str() {
                        "self" => owner.vertex(),
                        name => match self.named_cursor(name, Some(owner)) {
                            Some(Cursor::Element(ElementId::Vertex(vertex))) => Some(vertex),
                            _ => None,
                        },
                    };
                    let Some((source, (words, requests))) = source.and_then(|source| Some((source, asking.get(&source)?)))
                    else {
                        return;
                    };
                    if path[1] != words.told {
                        return;
                    }
                    if path.len() > 2 || (owner.vertex().is_none() && requests.iter().any(|request| request.guarded)) {
                        failed.push(expr.range);
                        return;
                    }
                    *expr = self.told(owner, source, words, requests, &mut kept);
                    read = true;
                });
            }
            for range in failed {
                self.errors.extend(error(
                    range,
                    "the exchange is a list that a step reads whole, index or spread it there",
                ));
            }
            if kept.is_empty() {
                self.fields.insert((owner, property), attrs);
            } else {
                let range = kept[0].range;
                self.keep(&mut attrs, kept, owner, range);
                self.fields(owner, property, &attrs);
            }
        }
        let lowered: Vec<_> = self.slots.drain().collect();
        self.retired.extend(lowered);
    }

    // The exchange of a vertex that asks, as a reader is told it: what opened it, what it asked for
    // and what each target answered. A request that may not be made is kept on the reader as a list.
    fn told(
        &mut self,
        reader: ElementId,
        asker: VertexId,
        words: &crate::ext::Asking,
        requests: &[Request],
        kept: &mut Vec<ast::Attr>,
    ) -> ast::Expr {
        let first = &requests[0];
        let spread = ExprKind::Spread(Box::new(read(&[&first.asker, words.opens], first.range)));
        let mut items = vec![
            ast::Expr::new(spread, first.range),
            read(&[&first.asker, words.gives], first.range),
        ];
        for request in requests {
            let range = request.range;
            let scopes = self.rule_fields.entry(reader).or_default();
            if !scopes.iter().any(|scope| scope.values.contains_key(&request.asked)) {
                scopes.push(RuleBindings {
                    range,
                    values: Rc::new(BTreeMap::from([
                        (request.asker.clone(), vec![ElementId::Vertex(asker)]),
                        (request.asked.clone(), vec![ElementId::Vertex(request.target)]),
                    ])),
                });
            }
            let target = (ElementId::Vertex(request.target), false);
            let fails = (words.fails).filter(|field| {
                self.fields
                    .get(&target)
                    .is_some_and(|attrs| attrs.iter().any(|attr| attr.key == *field))
            });
            let answer = (words.answer)(&crate::ext::Asked {
                id: read(&[&request.asker, "local", &request.key, "id"], range),
                target: read(&[&request.asked], range),
                value: read(&[&request.asked, words.takes.1], range),
                failed: fails.map(|field| read(&[&request.asked, field], range)),
                range,
            });
            if request.guarded {
                let answers = format!("{}_answers", request.key);
                if !kept.iter().any(|attr| attr.key == answers) {
                    kept.push(ast::Attr {
                        key: answers.clone(),
                        value: when(read(&[&request.asker, "local", &request.key, "called"], range), answer, range),
                        range,
                    });
                }
                let spread = ExprKind::Spread(Box::new(read(&["self", "local", &answers], range)));
                items.push(ast::Expr::new(spread, range));
            } else {
                items.push(answer);
            }
        }
        ast::Expr::new(ExprKind::Array(items), first.range)
    }

    // What a target states and what it is asked with. A target a keeper answers is asked with what
    // its action declares, and any other with the names its arguments are written under.
    fn asked_shape(&self, target: VertexId, asked: &ast::Expr) -> (Vec<String>, crate::ext::Parameters) {
        let props = self.fields.get(&(ElementId::Vertex(target), true));
        let stated: Vec<String> = (props.into_iter().flatten()).map(|attr| attr.key.clone()).collect();
        let written: Vec<(&str, Option<&'static str>)> = match &asked.kind {
            ExprKind::Object(entries) => (entries.iter())
                .filter_map(|entry| match entry {
                    ast::ObjectItem::Attr(attr) => Some((
                        attr.key.as_str(),
                        match &attr.value.kind {
                            ExprKind::Str(_) => Some("string"),
                            ExprKind::Num(_) => Some("number"),
                            ExprKind::Bool(_) => Some("boolean"),
                            ExprKind::Array(_) => Some("array"),
                            ExprKind::Object(_) => Some("object"),
                            _ => None,
                        },
                    )),
                    ast::ObjectItem::Spread(_) => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let action = (self.model.vertices[target.0].def.detail::<crate::ext::Serving>()).and_then(|words| {
            let props = props?;
            props.iter().find(|attr| attr.key == words.of)?;
            match &props.iter().find(|attr| attr.key == words.action)?.value.kind {
                ExprKind::Str(name) => self.model.edges.iter().find(|edge| edge.kind == *name),
                _ => None,
            }
        });
        let declared = action
            .map(|edge| &edge.def.description().fields)
            .filter(|fields| !fields.is_empty());
        let parameters = match declared {
            Some(fields) => (fields.iter())
                .map(|field| {
                    let ty = match field.ty {
                        FieldType::Any => None,
                        ty => Some(ty.name()),
                    };
                    let given = field.required || written.iter().any(|(name, _)| *name == field.name);
                    (field.name.clone(), ty, given)
                })
                .collect(),
            None => written.iter().map(|(name, ty)| ((*name).to_owned(), *ty, true)).collect(),
        };
        (stated, parameters)
    }

    // writes the targets a step may ask for where its kind lists them, beside what the author wrote there
    fn list(
        &mut self,
        attrs: &mut Vec<ast::Attr>,
        owner: ElementId,
        listing: crate::ext::Listing,
        requests: &[&Request],
        range: SrcRange,
    ) {
        // a target written twice under one name is listed once
        let mut known = Vec::new();
        let requests: Vec<&Request> = (requests.iter().copied())
            .filter(|request| {
                let name = self.model.vertices[request.target.0].name.clone();
                let props = self.fields.get(&(ElementId::Vertex(request.target), true));
                let stated = (props.into_iter().flatten())
                    .find(|attr| attr.key == "name")
                    .and_then(|attr| match &attr.value.kind {
                        ExprKind::Str(text) => Some(text.clone()),
                        _ => None,
                    });
                let key = stated.or(name).unwrap_or_else(|| request.asked.clone());
                let fresh = !known.contains(&key);
                known.push(key);
                fresh
            })
            .collect();
        for request in &requests {
            let scopes = self.rule_fields.entry(owner).or_default();
            if !scopes.iter().any(|scope| scope.values.contains_key(&request.asked)) {
                scopes.push(RuleBindings {
                    range: request.range,
                    values: Rc::new(BTreeMap::from([(
                        request.asked.clone(),
                        vec![ElementId::Vertex(request.target)],
                    )])),
                });
            }
        }
        let entries = (requests.iter())
            .map(|request| {
                (listing.entry)(&crate::ext::Offered {
                    target: read(&[&request.asked], request.range),
                    stated: request.stated.clone(),
                    parameters: request.parameters.clone(),
                    range: request.range,
                })
            })
            .collect();
        let item = ast::ObjectItem::Attr(ast::Attr {
            key: listing.key.to_owned(),
            value: ast::Expr::new(ExprKind::Array(entries), range),
            range,
        });
        let slot = Slot {
            owner,
            property: false,
            path: vec![listing.field.to_owned()],
        };
        let written = (attrs.iter().position(|attr| attr.key == listing.field)).map(|at| attrs.remove(at));
        let written = written.filter(|_| self.defaults.remove(&slot).is_none());
        let entries = match written.map(|attr| attr.value) {
            None => vec![item],
            Some(ast::Expr {
                kind: ExprKind::Object(mut entries),
                ..
            }) => {
                // a list the author wrote stands
                let stated = |entry: &ast::ObjectItem| matches!(entry, ast::ObjectItem::Attr(attr) if attr.key == listing.key);
                if !entries.iter().any(stated) {
                    entries.push(item);
                }
                entries
            }
            Some(ast::Expr {
                kind: ExprKind::Null, ..
            }) => vec![item],
            Some(other) => vec![ast::ObjectItem::Spread(other), item],
        };
        attrs.push(ast::Attr {
            key: listing.field.to_owned(),
            value: ast::Expr::new(ExprKind::Object(entries), range),
            range,
        });
    }

    // adds values a vertex keeps for its own expressions to the ones its author wrote
    fn keep(&mut self, attrs: &mut Vec<ast::Attr>, kept: Vec<ast::Attr>, owner: ElementId, range: SrcRange) {
        if kept.is_empty() {
            return;
        }
        let local = Slot {
            owner,
            property: false,
            path: vec!["local".to_owned()],
        };
        let written = (attrs.iter().position(|attr| attr.key == "local")).map(|at| attrs.remove(at));
        let written = written.filter(|_| self.defaults.remove(&local).is_none());
        let mut entries = match written.map(|attr| (attr.range, attr.value.kind)) {
            None => Vec::new(),
            Some((_, ExprKind::Object(entries))) => entries,
            Some((range, _)) => {
                self.errors.extend(error(
                    range,
                    "a step that asks keeps its requests in `local`, so write `local` as an object",
                ));
                Vec::new()
            }
        };
        for attr in kept {
            let taken = entries
                .iter()
                .any(|entry| matches!(entry, ast::ObjectItem::Attr(written) if written.key == attr.key));
            if taken {
                self.errors.extend(error(
                    attr.range,
                    format!(
                        "`local.{}` is where this step keeps a request, so name the value another way",
                        attr.key
                    ),
                ));
                continue;
            }
            entries.push(ast::ObjectItem::Attr(attr));
        }
        attrs.push(ast::Attr {
            key: "local".to_owned(),
            value: ast::Expr::new(ExprKind::Object(entries), range),
            range,
        });
    }
}

// Element ids index dense arrays. Rebuild those indices before lowering fields on the surviving graph.
struct Surviving {
    ids: BTreeMap<ElementId, ElementId>,
}

impl Surviving {
    fn new(model: &Model, removed: &BTreeSet<ElementId>) -> Self {
        let mut ids = BTreeMap::new();
        let mut record = |count: usize, id: fn(usize) -> ElementId| {
            for (new, old) in (0..count).map(id).filter(|e| !removed.contains(e)).enumerate() {
                ids.insert(old, id(new));
            }
        };
        record(model.vertices.len(), |i| VertexId(i).into());
        record(model.edges.len(), |i| ElementId::Edge(EdgeId(i)));
        record(model.splits.len(), |i| ElementId::Split(SplitId(i)));
        record(model.joins.len(), |i| ElementId::Join(JoinId(i)));
        Self { ids }
    }

    fn element(&self, old: ElementId) -> Option<ElementId> {
        if let ElementId::Connection(a, b) = old {
            let facets: Vec<_> = (a.0..=b.0).filter_map(|i| self.edge(EdgeId(i))).collect();
            return (!facets.is_empty()).then(|| ElementId::facets(&facets));
        }
        self.ids.get(&old).copied()
    }

    fn vertex(&self, old: VertexId) -> Option<VertexId> {
        self.element(old.into())?.vertex()
    }
    fn edge(&self, old: EdgeId) -> Option<EdgeId> {
        match self.ids.get(&ElementId::Edge(old))? {
            ElementId::Edge(id) => Some(*id),
            _ => unreachable!(),
        }
    }
    fn split(&self, old: SplitId) -> Option<SplitId> {
        match self.ids.get(&ElementId::Split(old))? {
            ElementId::Split(id) => Some(*id),
            _ => unreachable!(),
        }
    }
    fn join(&self, old: JoinId) -> Option<JoinId> {
        match self.ids.get(&ElementId::Join(old))? {
            ElementId::Join(id) => Some(*id),
            _ => unreachable!(),
        }
    }
    fn names(&self, names: &mut BTreeMap<String, ElementId>) {
        names.retain(|_, old| {
            self.element(*old).is_some_and(|new| {
                *old = new;
                true
            })
        });
    }
    fn paths(&self, paths: &mut Vec<GraphPath>) {
        paths.retain_mut(|path| {
            let origin = match path.origin {
                PathOrigin::Element(e) => self.element(e).map(PathOrigin::Element),
                PathOrigin::Join(j) => self.join(j).map(PathOrigin::Join),
                PathOrigin::Selector { split, target } => self
                    .split(split)
                    .zip(self.element(target))
                    .map(|(split, target)| PathOrigin::Selector { split, target }),
            };
            let Some(origin) = origin else { return false };
            path.origin = origin;
            self.steps(&mut path.steps);
            true
        });
    }
    fn steps(&self, steps: &mut Vec<PathStep>) {
        steps.retain_mut(|step| match step {
            PathStep::Edges(edges) => {
                *edges = edges.iter().filter_map(|e| self.edge(*e)).collect();
                !edges.is_empty()
            }
            PathStep::Split(id) => self.split(*id).is_some_and(|new| {
                *id = new;
                true
            }),
            PathStep::Arms(arms) => {
                for arm in arms.iter_mut() {
                    self.steps(arm);
                }
                arms.retain(|arm| !arm.is_empty());
                !arms.is_empty()
            }
        });
    }
}

impl Modeler {
    fn remove_elements(&mut self, mut removed: BTreeSet<ElementId>) {
        if removed.is_empty() {
            return;
        }
        self.lower_memberships();
        let mut incoming: HashMap<BindingId, Vec<EdgeId>> = HashMap::new();
        for (index, edge) in self.model.edges.iter().enumerate() {
            if let Some(wire) = &edge.wire {
                incoming.entry(wire.take).or_default().push(EdgeId(index));
            }
        }
        loop {
            let absent = |e: ElementId| match e {
                ElementId::Connection(a, b) => (a.0..=b.0).all(|i| removed.contains(&ElementId::Edge(EdgeId(i)))),
                _ => removed.contains(&e),
            };
            let orphan_port = |binding| {
                incoming
                    .get(&binding)
                    .is_some_and(|edges| edges.iter().all(|e| absent(ElementId::Edge(*e))))
            };
            let mut orphans = Vec::new();
            for (i, edge) in self.model.edges.iter().enumerate() {
                if edge.wire.as_ref().is_some_and(|w| orphan_port(w.give))
                    || absent(edge.source)
                    || absent(edge.target)
                    || edge.split.is_some_and(|s| absent(ElementId::Split(s)))
                {
                    orphans.push(ElementId::Edge(EdgeId(i)));
                }
            }
            for split in &self.model.splits {
                if absent(split.source) || split.branches.iter().flatten().all(|e| absent(ElementId::Edge(*e))) {
                    orphans.push(ElementId::Split(split.id));
                }
            }
            for join in &self.model.joins {
                if absent(join.target)
                    || join.inputs.iter().all(|e| absent(ElementId::Edge(*e)))
                    || join.split.is_some_and(|s| absent(ElementId::Split(s)))
                {
                    orphans.push(ElementId::Join(join.id));
                }
            }
            for (id, home) in &self.model.containers {
                if absent((*home).into()) {
                    orphans.push(*id);
                }
            }
            for (i, n) in self.model.vertices.iter().enumerate() {
                if n.def.derives(kinds::Set) && n.members.vertices.iter().all(|id| absent((*id).into())) {
                    orphans.push(VertexId(i).into());
                }
            }
            let n = removed.len();
            removed.extend(orphans);
            if n == removed.len() {
                break;
            }
        }
        let keep = Surviving::new(&self.model, &removed);
        for (take, inputs) in incoming {
            let binding = &self.model.bindings[take.0];
            let field = &binding.path[0];
            if removed.contains(&binding.owner) {
                continue;
            }
            if inputs.iter().all(|e| removed.contains(&ElementId::Edge(*e))) {
                if self
                    .kind_schema(binding.owner)
                    .is_some_and(|k| k.fields.iter().any(|f| f.name == *field && f.required))
                {
                    self.errors.extend(error(
                        binding.range,
                        format!("removing the last wire would orphan required field `{field}`"),
                    ));
                }
                if let Some(attrs) = self.fields.get_mut(&(binding.owner, false)) {
                    attrs.retain(|a| a.key != *field);
                }
            } else if inputs.iter().any(|e| removed.contains(&ElementId::Edge(*e))) {
                let owner = binding.owner;
                let key = (owner, false);
                let Some(index) = self
                    .fields
                    .get(&key)
                    .and_then(|attrs| attrs.iter().position(|a| a.key == *field))
                else {
                    continue;
                };
                let mut value = self.fields[&key][index].value.clone();
                if let ast::ExprKind::Port(port) = &mut value.kind
                    && let ast::PortDirection::Take(inputs) | ast::PortDirection::Relay(inputs) = &mut port.direction
                {
                    inputs.retain(|source| {
                        source.wire.as_ref().is_none_or(|reference| {
                            self.wire_reference(reference, owner)
                                .is_ok_and(|id| !removed.contains(&ElementId::Edge(id)))
                        })
                    });
                    self.fields.get_mut(&key).unwrap()[index].value = value;
                }
            }
        }
        let wires: Vec<_> = self
            .model
            .edges
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let w = e.wire.as_ref()?;
                let slot = |id: BindingId| {
                    let b = &self.model.bindings[id.0];
                    Some(Slot {
                        owner: keep.element(b.owner)?,
                        property: false,
                        path: b.path.clone(),
                    })
                };
                Some((
                    keep.edge(EdgeId(i))?,
                    slot(w.give)?,
                    slot(w.take)?,
                    w.arrivals.iter().filter_map(|id| keep.edge(*id)).collect::<Vec<_>>(),
                    e.range,
                ))
            })
            .collect();
        self.model.vertices = std::mem::take(&mut self.model.vertices)
            .into_iter()
            .enumerate()
            .filter_map(|(i, mut n)| {
                keep.vertex(VertexId(i))?;
                n.members.vertices = n.members.vertices.into_iter().filter_map(|id| keep.vertex(id)).collect();
                n.members.edges = n.members.edges.into_iter().filter_map(|id| keep.edge(id)).collect();
                Some(n)
            })
            .collect();
        self.model.edges = std::mem::take(&mut self.model.edges)
            .into_iter()
            .enumerate()
            .filter_map(|(i, mut edge)| {
                keep.edge(EdgeId(i))?;
                edge.source = keep.element(edge.source)?;
                edge.target = keep.element(edge.target)?;
                edge.split = edge.split.and_then(|id| keep.split(id));
                Some(edge)
            })
            .collect();
        self.model.splits.retain_mut(|split| {
            let Some(id) = keep.split(split.id) else { return false };
            split.id = id;
            split.source = keep.element(split.source).unwrap();
            for branch in &mut split.branches {
                *branch = branch.iter().filter_map(|id| keep.edge(*id)).collect();
            }
            split.branches.retain(|b| !b.is_empty());
            keep.paths(&mut split.continuations);
            true
        });
        self.model.joins.retain_mut(|join| {
            let Some(id) = keep.join(join.id) else { return false };
            join.id = id;
            join.target = keep.element(join.target).unwrap();
            join.inputs = join.inputs.iter().filter_map(|e| keep.edge(*e)).collect();
            join.split = join.split.and_then(|s| keep.split(s));
            true
        });
        self.model.graphs = std::mem::take(&mut self.model.graphs)
            .into_iter()
            .filter_map(|(id, mut graph)| {
                keep.names(&mut graph.names);
                keep.paths(&mut graph.paths);
                Some((keep.vertex(id)?, graph))
            })
            .collect();
        self.model.containers = std::mem::take(&mut self.model.containers)
            .into_iter()
            .filter_map(|(e, n)| Some((keep.element(e)?, keep.vertex(n)?)))
            .collect();
        keep.names(&mut self.model.names);
        keep.paths(&mut self.model.paths);
        self.raw_edges = self
            .model
            .edges
            .iter()
            .map(|e| RawEdge {
                source: Anchor::Resolved(e.source),
                target: Anchor::Resolved(e.target),
            })
            .collect();
        self.raw_splits = self
            .model
            .splits
            .iter()
            .map(|s| RawSplit {
                source: Anchor::Resolved(s.source),
            })
            .collect();
        self.raw_joins = self
            .model
            .joins
            .iter()
            .map(|j| RawJoin {
                inputs: j.inputs.iter().copied().map(RawInput::Arc).collect(),
                target: Anchor::Resolved(j.target),
            })
            .collect();
        self.edge_state = vec![RESOLVED; self.raw_edges.len()];
        self.split_state = vec![RESOLVED; self.raw_splits.len()];
        self.join_state = vec![RESOLVED; self.raw_joins.len()];
        self.continuations = vec![Vec::new(); self.raw_splits.len()];
        self.fields = std::mem::take(&mut self.fields)
            .into_iter()
            .filter_map(|((e, p), v)| Some(((keep.element(e)?, p), v)))
            .collect();
        self.element_indices = std::mem::take(&mut self.element_indices)
            .into_iter()
            .filter_map(|(e, v)| Some((keep.element(e)?, v)))
            .collect();
        self.families = std::mem::take(&mut self.families)
            .into_iter()
            .filter_map(|((home, name), mut family)| {
                let home = match home {
                    Some(n) => Some(keep.vertex(n)?),
                    None => None,
                };
                family.members.retain(|_, e| {
                    keep.element(*e).is_some_and(|new| {
                        *e = new;
                        true
                    })
                });
                Some(((home, name), family))
            })
            .collect();
        self.declarations = self
            .model
            .names
            .iter()
            .map(|(n, id)| ((None, n.clone()), self.element_range(*id)))
            .chain(
                self.model
                    .graphs
                    .iter()
                    .flat_map(|(home, g)| g.names.iter().map(move |(n, id)| ((Some(*home), n.clone()), *id)))
                    .map(|(key, id)| (key, self.element_range(id))),
            )
            .collect();
        self.computed = std::mem::take(&mut self.computed)
            .into_iter()
            .filter_map(|((e, n), v)| Some(((keep.element(e)?, n), v)))
            .collect();
        self.defaults = std::mem::take(&mut self.defaults)
            .into_iter()
            .filter_map(|(mut slot, v)| {
                slot.owner = keep.element(slot.owner)?;
                Some((slot, v))
            })
            .collect();
        self.rule_fields = std::mem::take(&mut self.rule_fields)
            .into_iter()
            .filter_map(|(e, mut scopes)| {
                let id = keep.element(e)?;
                for scope in &mut scopes {
                    for captured in Rc::make_mut(&mut scope.values).values_mut() {
                        *captured = captured.iter().filter_map(|e| keep.element(*e)).collect();
                    }
                }
                Some((id, scopes))
            })
            .collect();
        self.slots.clear();
        self.model.refs.clear();
        self.model.bindings.clear();
        self.context_reads.clear();
        for (id, give, take, arrivals, range) in wires {
            match both(self.binding(give, range), self.binding(take, range)) {
                Ok((give, take)) => self.model.edges[id.0].wire = Some(Wire { give, take, arrivals }),
                Err(diags) => self.errors.extend(diags),
            }
        }
    }
}

pub(super) fn model(
    ast: ast::GraphDocument,
    functions: &[FunctionDesc],
    built: &[fn() -> KindDef],
    renamed: &[HashMap<String, String>],
    user_count: usize,
    definition_count: usize,
) -> Result<Model> {
    let (result, expanded) = model_once(&ast, functions, built, renamed, user_count, definition_count);
    // the body of a graph definition is modeled where it is instantiated, so one that
    // nothing instantiates is instantiated once on the side and its mistakes are kept
    let unused: Vec<_> = (ast.definitions.iter())
        .filter(|definition| {
            let header = &definition.head.header;
            header.kind == "graph"
                && definition.range.source < user_count
                && header.name.as_ref().is_some_and(|name| !expanded.contains(name))
        })
        .collect();
    if unused.is_empty() {
        return result;
    }
    let mut probe = ast.clone();
    for definition in &unused {
        let header = &definition.head.header;
        let range = header.name_range.unwrap_or(header.range);
        probe.paths.push(ast::GraphPath {
            start: ast::GraphOrigin::Vertex(ast::GraphVertex::Declaration(ast::GraphVertexDecl {
                vertices: Vec::new(),
                paths: Vec::new(),
                members: Vec::new(),
                header: ast::GraphHeader {
                    indices: Vec::new(),
                    name: None,
                    name_range: None,
                    kind: header.name.clone().unwrap_or_default(),
                    kind_range: range,
                    props: None,
                    body: None,
                    range,
                },
                body: None,
                range,
            })),
            steps: Vec::new(),
            range,
        });
    }
    // the instance on the side has no properties and no surroundings, so only what
    // is wrong inside a body is reported
    let inside = |diag: &Diag| {
        unused.iter().any(|definition| {
            let (body, at) = (definition.head.range, diag.r#where);
            at.source == body.source && at.start >= definition.head.header.range.end && at.end <= body.end
        })
    };
    let found: Diags = (model_once(&probe, functions, built, renamed, user_count, definition_count).0)
        .err()
        .into_iter()
        .flatten()
        .filter(inside)
        .collect();
    match result {
        Ok(model) if found.is_empty() => Ok(model),
        Ok(_) => Err(found),
        Err(mut diags) => {
            diags.extend(found);
            Err(dedup(diags))
        }
    }
}

fn model_once(
    ast: &ast::GraphDocument,
    functions: &[FunctionDesc],
    built: &[fn() -> KindDef],
    renamed: &[HashMap<String, String>],
    user_count: usize,
    definition_count: usize,
) -> (Result<Model>, HashSet<String>) {
    let mut modeler = Modeler::new(functions);
    // no phase stops the next one: a failed element is marked, and later checks that
    // depend on it are skipped, so each independent mistake is reported once
    modeler.definitions(&ast.definitions, built, renamed, user_count, user_count + definition_count);
    let paths: Vec<_> = ast.paths.iter().flat_map(|path| modeler.paths(path, None)).collect();
    if ast.rules.is_empty() && ast.paths.is_empty() && ast.definitions.is_empty() && built.is_empty() {
        return (
            Err(error(SrcRange::new(0, 0), "expected at least one graph statement")),
            HashSet::new(),
        );
    }
    let mut resolved = Vec::new();
    for path in paths {
        resolved.extend(modeler.lower_path(path));
    }
    modeler.model.paths = resolved;
    for (container, raw) in std::mem::take(&mut modeler.inner_paths) {
        if let Some(path) = modeler.lower_path(raw) {
            modeler.model.graphs.get_mut(&container).unwrap().paths.push(path);
        }
    }
    for id in modeler.sets.keys().copied().collect::<Vec<_>>() {
        if let Err(errors) = modeler.resolve_set(id) {
            modeler.errors.extend(errors);
        }
    }
    modeler.apply_rules(&ast.rules);
    // what a keeper answers is written first, so the step that asked is told when a call was refused
    modeler.serves();
    modeler.asks();
    modeler.lower_ports();
    modeler.lower_fields();
    modeler.lower_memberships();
    let states = [&modeler.edge_state, &modeler.split_state, &modeler.join_state];
    let unresolved: HashSet<_> = (states[0].iter().enumerate())
        .filter_map(|(i, state)| (*state != RESOLVED).then_some(ElementId::Edge(EdgeId(i))))
        .chain(
            (states[1].iter().enumerate())
                .filter_map(|(i, state)| (*state != RESOLVED).then_some(ElementId::Split(SplitId(i)))),
        )
        .chain(
            (states[2].iter().enumerate()).filter_map(|(i, state)| (*state != RESOLVED).then_some(ElementId::Join(JoinId(i)))),
        )
        .collect();
    debug_assert!(unresolved.is_empty() || !modeler.errors.is_empty());
    // a read is judged against the whole graph, so one unresolved or unchecked element defers the check
    if unresolved.is_empty() && modeler.unchecked.is_empty() {
        modeler.check_context();
    }
    if let Err(diags) = check_kinds(&mut modeler.model, &modeler.unchecked, &unresolved) {
        modeler.errors.extend(diags);
    }
    let expanded = std::mem::take(&mut modeler.expanded);
    if modeler.errors.is_empty() {
        (Ok(modeler.model), expanded)
    } else {
        (Err(dedup(modeler.errors)), expanded)
    }
}

/// One element under check, with read access to the model it is in.
///
/// A kind's [`Element::check`](crate::traits::Element::check) receives one for each
/// element of the kind whose properties fit their schema. A check reads the element,
/// its properties and its neighbors, and reports what the kind rejects. It changes nothing.
pub struct Check<'a> {
    model: &'a Model,
    owner: ElementId,
    range: SrcRange,
    scope: &'a Scope,
}

// what every check of one compilation shares
struct Scope {
    // elements whose own mistakes are already reported
    unchecked: HashSet<ElementId>,
    // connections whose ends did not resolve
    unresolved: HashSet<ElementId>,
    // every binding, with a field that has an input or output role read as supplied at run time
    predicates: Vec<Binding>,
}

// whether a binding is a content field its kind gives an input or output role
fn has_role(model: &Model, binding: &Binding) -> bool {
    !binding.property
        && (model.kind_of(binding.owner).description().fields.iter()).any(|field| {
            binding.path.first() == Some(&field.name)
                && match field.role.as_deref() {
                    Some("input") => true,
                    Some("output") => binding.path.len() == 1,
                    _ => false,
                }
        })
}

impl Scope {
    fn new(model: &Model, unchecked: HashSet<ElementId>, unresolved: HashSet<ElementId>) -> Self {
        let mut predicates = model.bindings.clone();
        for (index, binding) in predicates.iter_mut().enumerate() {
            if has_role(model, binding) {
                binding.value = Value::Input {
                    binding: BindingId(index),
                    ty: binding.ty,
                };
            }
        }
        Self {
            unchecked,
            unresolved,
            predicates,
        }
    }
}

fn element_range(model: &Model, owner: ElementId) -> SrcRange {
    match owner {
        ElementId::Vertex(id) => model.vertices[id.0].range,
        ElementId::Connection(id, _) | ElementId::Edge(id) => model.edges[id.0].range,
        ElementId::Split(id) => model.splits[id.0].range,
        ElementId::Join(id) => model.joins[id.0].range,
    }
}

impl<'a> Check<'a> {
    fn new(model: &'a Model, scope: &'a Scope, owner: ElementId) -> Self {
        Self {
            model,
            owner,
            range: element_range(model, owner),
            scope,
        }
    }

    /// The element under check.
    pub fn element(&self) -> ElementId {
        self.owner
    }

    /// The model the element is in.
    pub fn model(&self) -> &'a Model {
        self.model
    }

    /// The kind of the element under check.
    pub fn kind(&self) -> KindDef {
        self.model.kind_of(self.owner)
    }

    /// The same view of another element, such as a branch of a split or an end of an edge.
    pub fn at(&self, element: ElementId) -> Check<'a> {
        Check::new(self.model, self.scope, element)
    }

    /// Whether an element has no mistake of its own reported so far.
    ///
    /// A check that reads a neighbor skips one that did not pass, since its mistake is already reported.
    pub fn passed(&self, element: ElementId) -> bool {
        !self.scope.unchecked.contains(&element)
    }

    /// Whether the ends of a connection resolved.
    pub fn resolved(&self, element: ElementId) -> bool {
        !self.scope.unresolved.contains(&element)
    }

    /// An error located at the element under check.
    pub fn error<T>(&self, message: impl Into<String>) -> Result<T> {
        self.error_at(self.range, message)
    }

    /// An error located somewhere else, such as at one property.
    pub fn error_at<T>(&self, range: SrcRange, message: impl Into<String>) -> Result<T> {
        Err(vec![Diag {
            when: DiagPhase::Validation,
            what: message.into(),
            r#where: range,
        }])
    }

    /// The value a value stands for, read through any reference to another field.
    pub fn follow(&self, mut value: &'a Value) -> &'a Value {
        while let Value::BindingRef(id, _) = value {
            value = &self.model.bindings[id.0].value;
        }
        value
    }

    /// A property of the element as written, with its location.
    pub fn binding(&self, name: &str) -> Option<&'a Binding> {
        properties(self.model, self.owner)
            .iter()
            .map(|id| &self.model.bindings[id.0])
            .find(|binding| binding.path == [name])
    }

    /// The value of a property of the element, read through any reference to another field.
    pub fn property(&self, name: &str) -> Option<&'a Value> {
        self.binding(name).map(|binding| self.follow(&binding.value))
    }

    /// A property the element must have, with an error at the element when it is missing.
    pub fn required(&self, name: &str) -> Result<&'a Value> {
        self.property(name)
            .map(Ok)
            .unwrap_or_else(|| self.error(format!("missing required property `{name}`")))
    }

    /// A property that is one of a set of constant strings, or the default when it is left out.
    pub fn choice(&self, name: &str, default: &'a str, allowed: &[&str]) -> Result<&'a str> {
        match self.property(name) {
            None => Ok(default),
            Some(Value::Str(value)) if allowed.contains(&value.as_str()) => Ok(value),
            _ => self.error(format!("{name} must be a constant value from {}", allowed.join(", "))),
        }
    }

    /// A property that is a constant boolean, or the default when it is left out.
    pub fn boolean(&self, name: &str, default: bool) -> Result<bool> {
        match self.property(name) {
            None => Ok(default),
            Some(Value::Bool(value)) => Ok(*value),
            _ => self.error(format!("{name} must be a constant boolean")),
        }
    }

    /// A value as a constant nonnegative integer, with `name` saying what it is in the error.
    pub fn count(&self, value: &Value, name: &str) -> Result<usize> {
        if let Value::Num(Number::Int(value)) = value
            && let Ok(value) = usize::try_from(*value)
        {
            return Ok(value);
        }
        self.error(format!("{name} must be a constant nonnegative integer"))
    }

    /// A property that is a positive count: the default when left out, and nothing when it is known only on evaluation.
    pub fn positive_count(&self, name: &str, default: Option<usize>) -> Result<Option<usize>> {
        let Some(value) = self.property(name) else {
            return Ok(default);
        };
        self.typed(value, FieldType::Number)?;
        if !expr::constant(value) {
            return Ok(None);
        }
        let count = self.count(value, name)?;
        if count == 0 {
            return self.error(format!("{name} must be positive"));
        }
        Ok(Some(count))
    }

    /// A property holding `min` and `max` counts.
    pub fn bounds(&self, name: &str) -> Result<DegreeBounds> {
        let Some(value) = self.property(name) else {
            return Ok(DegreeBounds::default());
        };
        let Value::Object(object) = value else {
            return self.error(format!("{name} must contain min or max bounds"));
        };
        let mut bounds = DegreeBounds::default();
        for field in &object.elem {
            let value = self.count(self.follow(&field.value), name)?;
            match field.key.as_str() {
                "min" => bounds.min = Some(value),
                "max" => bounds.max = Some(value),
                _ => return self.error(format!("unknown {name} bound `{}`", field.key)),
            }
        }
        if matches!((bounds.min, bounds.max), (Some(min), Some(max)) if min > max) {
            return self.error(format!("{name} minimum exceeds maximum"));
        }
        Ok(bounds)
    }

    /// Whether a value can have a type, as far as that is known before evaluation.
    pub fn typed(&self, value: &Value, ty: FieldType) -> Result<()> {
        let mut pending = expr::dependencies(value);
        let mut bindings = Vec::new();
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id) {
                let binding = &self.model.bindings[id.0];
                pending.extend(expr::dependencies(&binding.value));
                bindings.push((id, binding.value.clone(), binding.ty, false));
            }
        }
        expr::schema_type(
            expr::ReferenceValue {
                value: value.clone(),
                bindings,
            },
            ty,
            self.range,
        )
    }

    /// Whether a value is known before evaluation.
    pub fn constant(&self, value: &Value) -> bool {
        expr::constant(value)
    }

    // a value with the bindings it reads, where a field with a role is supplied at run time
    fn reference(&self, value: &Value) -> ReferenceValue {
        let mut pending = expr::dependencies(value);
        let mut seen = HashSet::new();
        let mut bindings = Vec::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let binding = &self.scope.predicates[id.0];
            pending.extend(expr::dependencies(&binding.value));
            bindings.push((id, binding.value.clone(), binding.ty, false));
        }
        ReferenceValue {
            value: value.clone(),
            bindings,
        }
    }

    /// Whether a property as written can be a guard, with an error at the property when it cannot.
    pub fn condition(&self, binding: &Binding) -> Result<()> {
        expr::boolean(self.reference(&binding.value), binding.range)
    }

    /// Whether a property as written can have a type, with an error at the property when it cannot.
    pub fn fits(&self, binding: &Binding, ty: FieldType) -> Result<()> {
        expr::schema_type(self.reference(&binding.value), ty, binding.range)
    }

    /// Whether two guards can be proven never to hold together.
    pub fn disjoint(&self, a: &Value, b: &Value) -> bool {
        disjoint(a, b, &self.scope.predicates)
    }

    // the property schema of the built-in kind the element's kind is or extends
    fn properties(&self) -> Result<()> {
        let kind = kinds::built_in(&self.kind());
        let mut errors = Vec::new();
        for descriptor in &kind.description().properties {
            let checked = match self.property(&descriptor.name) {
                Some(value) => self.typed(value, descriptor.ty),
                None if descriptor.required => self.error(format!("missing required property `{}`", descriptor.name)),
                None => Ok(()),
            };
            if let Err(diags) = checked {
                errors.extend(diags);
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}

fn properties(model: &Model, owner: ElementId) -> &[BindingId] {
    match owner {
        ElementId::Vertex(id) => &model.vertices[id.0].props,
        ElementId::Connection(_, _) => &[],
        ElementId::Edge(id) => &model.edges[id.0].props,
        ElementId::Split(id) => &model.splits[id.0].props,
        ElementId::Join(id) => &model.joins[id.0].props,
    }
}

// each check reports its own failure and the rest still run, an element whose own
// mistake is already reported is not checked again
fn check_kinds(model: &mut Model, unchecked: &HashSet<ElementId>, unresolved: &HashSet<ElementId>) -> Result<()> {
    let elements: Vec<_> = (0..model.vertices.len())
        .map(|i| ElementId::Vertex(VertexId(i)))
        .chain((0..model.edges.len()).map(|i| ElementId::Edge(EdgeId(i))))
        .chain((0..model.splits.len()).map(|i| ElementId::Split(SplitId(i))))
        .chain((0..model.joins.len()).map(|i| ElementId::Join(JoinId(i))))
        .collect();
    let mut scope = Scope::new(model, unchecked.clone(), unresolved.clone());
    let mut errors = Vec::new();
    // an edge's orientation is judged whatever else is wrong with it
    for (index, edge) in model.edges.iter().enumerate() {
        let allowed = model.kind_of(ElementId::Edge(EdgeId(index))).description().direction;
        if !allowed.unwrap_or(Directions::Either).allows(edge.direction) {
            errors.extend(error(edge.range, "edge direction is not permitted by its kind"));
        }
    }
    // a kind's own check would describe a property mistake a second time
    let mut failed = Vec::new();
    for owner in &elements {
        if !scope.unchecked.contains(owner)
            && let Err(diags) = Check::new(model, &scope, *owner).properties()
        {
            failed.push(*owner);
            errors.extend(diags);
        }
    }
    scope.unchecked.extend(failed);
    let mut subgraphs = Vec::new();
    for owner in &elements {
        if scope.unchecked.contains(owner) {
            continue;
        }
        let cx = Check::new(model, &scope, *owner);
        let kind = cx.kind();
        match kind.check(&cx) {
            Err(diags) => errors.extend(diags),
            Ok(()) => {
                if let ElementId::Vertex(vertex) = *owner
                    && (kind.derives(kinds::Subgraph) || (kind.container().is_some() && kinds::constrained(&cx)))
                {
                    match kinds::subgraph(&cx, vertex) {
                        Ok(Some(selection)) => subgraphs.push(selection),
                        Ok(None) => (),
                        Err(diags) => errors.extend(diags),
                    }
                }
            }
        }
    }
    model.subgraphs = subgraphs;
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

// ---- composition ----

// every action kind, by name
fn action_kinds(model: &Model) -> BTreeSet<String> {
    let mut all = BTreeSet::from(["action".to_owned()]);
    all.extend(
        (model.kinds.iter())
            .filter(|kind| kind.def.derives(kinds::Action))
            .map(|kind| kind.name.clone()),
    );
    all
}

// the action kinds a list of declared ones stands for: each one and whatever extends it
fn action_closure(
    model: &Model,
    all: &BTreeSet<String>,
    declared: &[String],
    vertex: VertexId,
    verb: &str,
) -> Result<BTreeSet<String>> {
    let mut errors = Vec::new();
    let mut set = BTreeSet::new();
    for name in declared {
        if !all.contains(name) {
            errors.extend(error(
                model.vertices[vertex.0].range,
                format!(
                    "`{}` {verb} `{name}`, which is not an action kind, an action kind is an edge kind that extends action",
                    model.vertices[vertex.0].kind
                ),
            ));
        }
        set.extend(all.iter().filter(|action| model.derives(action, name)).cloned());
    }
    if errors.is_empty() { Ok(set) } else { Err(errors) }
}

// one composition as it is written: its direct members with what each emits, accepts and times
struct Level {
    emits: BTreeSet<String>,
    accepts: BTreeSet<String>,
    // what a member times, which a composition does not pass on to what is around it
    times: BTreeSet<String>,
    // every action exchanged inside, which nothing outside may use
    hidden: BTreeSet<String>,
}

struct Composer<'a> {
    model: &'a Model,
    all: BTreeSet<String>,
    members: Vec<Member>,
    errors: Diags,
}

impl Composer<'_> {
    fn level(&mut self, composition: VertexId, holders: &[VertexId]) -> Level {
        let model = self.model;
        let mut holders = holders.to_vec();
        holders.push(composition);
        let inside = |element: &ElementId| model.containers.get(element) == Some(&composition);
        // a vertex that is no graph has no actions: it is what the members share, and takes no step
        let member = |element: ElementId| {
            element
                .vertex()
                .is_none_or(|vertex| model.composes(vertex) || model.vertices[vertex.0].def.derives(kinds::Graph))
        };
        for (index, edge) in model.edges.iter().enumerate() {
            if inside(&ElementId::Edge(EdgeId(index))) && (member(edge.source) || member(edge.target)) {
                self.errors.extend(error(
                    edge.range,
                    "the members of a composition are not joined by edges, they meet through the actions they emit and accept",
                ));
            }
        }
        let mut parts: Vec<(VertexId, Level, std::ops::Range<usize>)> = Vec::new();
        for index in 0..model.vertices.len() {
            let vertex = VertexId(index);
            if !inside(&ElementId::Vertex(vertex)) {
                continue;
            }
            let first = self.members.len();
            let level = if model.composes(vertex) {
                self.level(vertex, &holders)
            } else if model.vertices[index].def.derives(kinds::Graph) {
                match self.member(vertex, &holders) {
                    Some(member) => {
                        let level = Level {
                            emits: member.emits.clone(),
                            accepts: member.accepts.clone(),
                            times: member.times.clone(),
                            hidden: BTreeSet::new(),
                        };
                        self.members.push(member);
                        level
                    }
                    None => continue,
                }
            } else {
                continue;
            };
            parts.push((vertex, level, first..self.members.len()));
        }
        if parts.is_empty() && self.errors.is_empty() {
            self.errors.extend(error(
                model.vertices[composition.0].range,
                "a composition needs a member, and a member is a graph",
            ));
        }
        // composability: no action is emitted by two members or accepted by two, and what one exchanges inside is its own
        for (position, (vertex, level, _)) in parts.iter().enumerate() {
            for (other, theirs, _) in &parts[position + 1..] {
                let names = (model.label(*vertex), model.label(*other));
                let at = model.vertices[other.0].range;
                if let Some(action) = level.emits.intersection(&theirs.emits).next() {
                    let what = format!(
                        "`{action}` is emitted by both `{}` and `{}`, one member emits an action",
                        names.0, names.1
                    );
                    self.errors.extend(error(at, what));
                }
                if let Some(action) = level.accepts.intersection(&theirs.accepts).next() {
                    let what = format!(
                        "`{action}` is accepted by both `{}` and `{}`, one member accepts an action",
                        names.0, names.1
                    );
                    self.errors.extend(error(at, what));
                }
                if let Some(action) = level.times.intersection(&theirs.times).next() {
                    let what = format!(
                        "`{action}` is timed by both `{}` and `{}`, one member times an action",
                        names.0, names.1
                    );
                    self.errors.extend(error(at, what));
                }
                for (inner, outer, (holds, uses)) in [(level, theirs, names), (theirs, level, (names.1, names.0))] {
                    let used: BTreeSet<_> = (outer.emits.iter().chain(&outer.accepts).chain(&outer.times))
                        .cloned()
                        .collect();
                    if let Some(action) = inner.hidden.intersection(&used).next() {
                        let what =
                            format!("`{action}` is exchanged inside `{holds}`, so `{uses}` cannot emit, accept or time it");
                        self.errors.extend(error(at, what));
                    }
                }
            }
        }
        // an action is timed where it is made, beside the member that emits it
        for (position, (vertex, level, _)) in parts.iter().enumerate() {
            for action in &level.times {
                let emitted = (parts.iter().enumerate())
                    .any(|(other, (_, theirs, _))| other != position && theirs.emits.contains(action));
                if !emitted {
                    let what = format!(
                        "`{action}` is timed by `{}`, and no member beside it emits it",
                        model.label(*vertex)
                    );
                    self.errors.extend(error(model.vertices[vertex.0].range, what));
                }
            }
        }
        let mut shared = BTreeSet::new();
        for (position, (_, level, emitters)) in parts.iter().enumerate() {
            for (other, (_, theirs, acceptors)) in parts.iter().enumerate() {
                if position == other {
                    continue;
                }
                for action in level.emits.intersection(&theirs.accepts) {
                    shared.insert(action.clone());
                    let emitter = emitters.clone().find(|&member| self.members[member].emits.contains(action));
                    let acceptor = acceptors
                        .clone()
                        .find(|&member| self.members[member].accepts.contains(action));
                    if let (Some(emitter), Some(acceptor)) = (emitter, acceptor) {
                        self.members[emitter].partners.insert(action.clone(), acceptor);
                    }
                }
                // a member that times an action goes with whichever member here emits it
                for action in level.emits.intersection(&theirs.times) {
                    let emitter = emitters.clone().find(|&member| self.members[member].emits.contains(action));
                    let timer = acceptors.clone().find(|&member| self.members[member].times.contains(action));
                    if let (Some(emitter), Some(timer)) = (emitter, timer) {
                        self.members[emitter].timers.entry(action.clone()).or_default().push(timer);
                    }
                }
            }
        }
        let all = |pick: fn(&Level) -> &BTreeSet<String>| -> BTreeSet<String> {
            (parts.iter().flat_map(|(_, level, _)| pick(level)))
                .filter(|action| !shared.contains(*action))
                .cloned()
                .collect()
        };
        let mut hidden: BTreeSet<String> = parts.iter().flat_map(|(_, level, _)| level.hidden.iter().cloned()).collect();
        hidden.extend(shared.iter().cloned());
        Level {
            emits: all(|level| &level.emits),
            accepts: all(|level| &level.accepts),
            times: BTreeSet::new(),
            hidden,
        }
    }

    fn member(&mut self, graph: VertexId, holders: &[VertexId]) -> Option<Member> {
        let model = self.model;
        let name = model.label(graph);
        let description = model.vertices[graph.0].def.description().clone();
        let before = self.errors.len();
        let mut interface = |declared: &[String], verb: &str| match action_closure(model, &self.all, declared, graph, verb) {
            Ok(set) => set,
            Err(diags) => {
                self.errors.extend(diags);
                BTreeSet::new()
            }
        };
        let emits = interface(&description.emits, "emits");
        let accepts = interface(&description.accepts, "accepts");
        let times = interface(&description.times, "times");
        if let Some(action) = emits.intersection(&accepts).next() {
            let what = format!("`{name}` both emits and accepts `{action}`, a member emits an action or accepts it");
            self.errors.extend(error(model.vertices[graph.0].range, what));
        }
        if let Some(action) = times
            .iter()
            .find(|action| emits.contains(*action) || accepts.contains(*action))
        {
            let what = format!("`{name}` times `{action}` and takes part in it, a member times what the others do");
            self.errors.extend(error(model.vertices[graph.0].range, what));
        }
        let inside = |element: ElementId| model.containers.get(&element) == Some(&graph);
        // what a state calls runs inside it, and is no state of the member
        let mut called: BTreeSet<VertexId> = BTreeSet::new();
        let mut pending: Vec<VertexId> = (model.edges.iter())
            .filter(|edge| edge.def.call().is_some())
            .filter_map(|edge| edge.target.vertex())
            .collect();
        while let Some(vertex) = pending.pop() {
            if inside(ElementId::Vertex(vertex)) && called.insert(vertex) {
                pending.extend(
                    (model.edges.iter())
                        .filter(|edge| edge.source == ElementId::Vertex(vertex) && edge.def.control().is_some())
                        .filter_map(|edge| match edge.target {
                            ElementId::Join(join) => model.joins[join.0].target.vertex(),
                            other => other.vertex(),
                        }),
                );
            }
        }
        let private = |element: ElementId| match element {
            ElementId::Vertex(vertex) => called.contains(&vertex),
            _ => false,
        };
        // the states are the vertices the entry leads to. Any other vertex written in the
        // member is something the member holds and reads by name, and takes no step
        let steps = |edge: &Edge| edge.def.control().is_some() && edge.def.call().is_none();
        let mut led: BTreeSet<VertexId> = BTreeSet::new();
        let mut pending: Vec<VertexId> = (model.edges.iter().enumerate())
            .filter(|(index, edge)| {
                inside(ElementId::Edge(EdgeId(*index)))
                    && edge.source == ElementId::Vertex(graph)
                    && edge.def.derives(kinds::Entry)
            })
            .filter_map(|(_, edge)| edge.target.vertex())
            .collect();
        while let Some(vertex) = pending.pop() {
            if !inside(ElementId::Vertex(vertex)) || called.contains(&vertex) || !led.insert(vertex) {
                continue;
            }
            pending.extend(
                (model.edges.iter())
                    .filter(|edge| edge.source == ElementId::Vertex(vertex) && steps(edge))
                    .filter_map(|edge| edge.target.vertex()),
            );
        }
        let states: Vec<VertexId> = (0..model.vertices.len())
            .map(VertexId)
            .filter(|vertex| led.contains(vertex))
            .collect();
        let held = |element: ElementId| match element {
            ElementId::Vertex(vertex) => vertex != graph && !led.contains(&vertex),
            _ => false,
        };
        let sequential = "a member of a composition is sequential: its states are vertices, joined one edge at a time";
        for (index, join) in model.joins.iter().enumerate() {
            let fed = (join.inputs.iter()).any(|input| !held(model.edges[input.0].source));
            if inside(ElementId::Join(JoinId(index))) && !private(join.target) && (fed || !held(join.target)) {
                self.errors.extend(error(join.range, format!("{sequential}, with no join")));
            }
        }
        let mut choices: BTreeMap<VertexId, BTreeSet<Option<SplitId>>> = BTreeMap::new();
        for (index, split) in model.splits.iter().enumerate() {
            if !inside(ElementId::Split(SplitId(index))) || private(split.source) || held(split.source) {
                continue;
            }
            if !split.def.derives(kinds::Exclusive) || split.branches.iter().any(|branch| branch.len() != 1) {
                let what = format!("{sequential}, so a member chooses among its own steps with an exclusive split");
                self.errors.extend(error(split.range, what));
            }
        }
        let mut entries = Vec::new();
        let mut exits = BTreeSet::new();
        let mut moves: BTreeMap<VertexId, Vec<Move>> = BTreeMap::new();
        for (index, edge) in model.edges.iter().enumerate() {
            let id = EdgeId(index);
            if !inside(ElementId::Edge(id)) || !steps(edge) || private(edge.source) || held(edge.source) {
                continue;
            }
            if edge.source == ElementId::Vertex(graph) && edge.def.derives(kinds::Entry) {
                match edge.target.vertex().filter(|vertex| states.contains(vertex)) {
                    Some(start) => entries.push((id, start)),
                    None => self
                        .errors
                        .extend(error(edge.range, format!("{sequential}, and an entry leads to one"))),
                }
                continue;
            }
            let Some(from) = edge.source.vertex().filter(|vertex| states.contains(vertex)) else {
                self.errors.extend(error(edge.range, sequential));
                continue;
            };
            if edge.target == ElementId::Vertex(graph) && edge.def.derives(kinds::Exit) {
                exits.insert(from);
                continue;
            }
            let Some(to) = edge.target.vertex().filter(|vertex| states.contains(vertex)) else {
                self.errors.extend(error(edge.range, sequential));
                continue;
            };
            let role = if !edge.def.derives(kinds::Action) {
                Role::Internal
            } else if emits.contains(&edge.kind) {
                Role::Emit
            } else if accepts.contains(&edge.kind) {
                Role::Accept
            } else if times.contains(&edge.kind) {
                Role::Time
            } else {
                let what = format!(
                    "`{}` is an action `{name}` neither emits, accepts nor times, state it on the kind with -|:emits|->({}), -|:accepts|->({}) or -|:times|->({})",
                    edge.kind, edge.kind, edge.kind, edge.kind
                );
                self.errors.extend(error(edge.range, what));
                continue;
            };
            if matches!(role, Role::Accept | Role::Time) {
                if edge.split.is_some() {
                    let what = "an action a member accepts or times is not the member's choice, write it outside the split";
                    self.errors.extend(error(edge.range, what));
                }
            } else {
                choices.entry(from).or_default().insert(edge.split);
                if model.edges.iter().take(index).any(|earlier| {
                    earlier.source == edge.source
                        && earlier.split.is_none()
                        && edge.split.is_none()
                        && earlier.def.control().is_some()
                        && earlier.def.call().is_none()
                        && !earlier.def.derives(kinds::Exit)
                        && !(earlier.def.derives(kinds::Action)
                            && (accepts.contains(&earlier.kind) || times.contains(&earlier.kind)))
                }) {
                    let what = format!(
                        "`{}` has more than one step of its own to take, choose among them with an exclusive split",
                        model.label(from)
                    );
                    self.errors.extend(error(edge.range, what));
                }
            }
            moves.entry(from).or_default().push(Move { edge: id, role, to });
        }
        for (state, ways) in &choices {
            if ways.len() > 1 {
                let what = format!(
                    "`{}` has more than one step of its own to take, choose among them with one exclusive split",
                    model.label(*state)
                );
                self.errors.extend(error(model.vertices[state.0].range, what));
            }
            if exits.contains(state) {
                let what = format!(
                    "`{}` has an exit, so it accepts actions and takes no step of its own",
                    model.label(*state)
                );
                self.errors.extend(error(model.vertices[state.0].range, what));
            }
        }
        let &[(entry, start)] = entries.as_slice() else {
            let what = format!("`{name}` is a member of a composition and needs one entry, the state it starts in");
            self.errors.extend(error(model.vertices[graph.0].range, what));
            return None;
        };
        (self.errors.len() == before).then(|| Member {
            graph,
            holders: holders.to_vec(),
            entry,
            start,
            states,
            moves,
            exits,
            emits,
            accepts,
            times,
            partners: BTreeMap::new(),
            timers: BTreeMap::new(),
        })
    }
}

impl Model {
    /// Check the structural contract of a selection whose members and edges
    /// each occur exactly once in every group. The consumer establishes that
    /// correspondence before reusing the definition as its materialization.
    pub fn check_fixed_membership(&self, vertex: VertexId) -> Result<()> {
        let range = self.vertices[vertex.0].range;
        let selection = self
            .subgraphs
            .iter()
            .find(|s| s.vertex == vertex)
            .ok_or_else(|| error(range, "expected a subgraph selection"))?;
        let scope = Scope::new(self, HashSet::new(), HashSet::new());
        let check = Check {
            model: self,
            owner: ElementId::Vertex(vertex),
            range,
            scope: &scope,
        };
        kinds::structure(&check, selection)
    }

    /// Lays a composition out as its members. A member that is a composition is replaced by its own members.
    pub fn composition(&self, composition: VertexId) -> Result<Layout> {
        let mut composer = Composer {
            model: self,
            all: action_kinds(self),
            members: Vec::new(),
            errors: Vec::new(),
        };
        let level = composer.level(composition, &[]);
        if !composer.errors.is_empty() {
            return Err(composer.errors);
        }
        Ok(Layout {
            composition,
            members: composer.members,
            emits: level.emits,
            accepts: level.accepts,
        })
    }
}

// a composition is checked up to this many states of its product
const COMPOSITION_STATES: usize = 1 << 16;

/// Checks a composition: its members compose, and from their start states they
/// reach no illegal state and no state where they stop short of their exits.
///
/// A guard on an edge is taken to hold. A member that is a composition is
/// checked with the composition around it.
fn check_composition(model: &Model, composition: VertexId) -> Result<()> {
    if model.composition_of(composition).is_some() {
        return Ok(());
    }
    let layout = model.composition(composition)?;
    let start: Vec<VertexId> = layout.members.iter().map(|member| member.start).collect();
    let mut seen: HashMap<Vec<VertexId>, ()> = HashMap::from([(start.clone(), ())]);
    let mut queue = std::collections::VecDeque::from([start]);
    let place =
        |member: usize, state: VertexId| format!("`{}` at `{}`", model.label(layout.members[member].graph), model.label(state));
    while let Some(state) = queue.pop_front() {
        let mut next = Vec::new();
        let mut waits = false;
        for (index, member) in layout.members.iter().enumerate() {
            for step in member.moves.get(&state[index]).into_iter().flatten() {
                match step.role {
                    Role::Accept => waits |= layout.open(model, step),
                    // an action a member times happens when the member that emits it moves
                    Role::Time => {}
                    Role::Internal => next.extend(layout.after(model, &state, index, step)),
                    Role::Emit => {
                        let action = &model.edges[step.edge.0].kind;
                        if let Some(partner) = layout.partner(index, action)
                            && layout.accepting(model, partner, state[partner], action).is_empty()
                        {
                            return Err(error(
                                model.edges[step.edge.0].range,
                                format!(
                                    "{} emits `{action}`, which {} cannot accept",
                                    place(index, state[index]),
                                    place(partner, state[partner])
                                ),
                            ));
                        }
                        // where the member that times the action has no edge for it, the action waits
                        next.extend(layout.after(model, &state, index, step));
                    }
                }
            }
        }
        // a member that only times the others does not hold the composition open
        let short: Vec<usize> = (0..layout.members.len())
            .filter(|&index| !layout.members[index].passive() && !layout.members[index].exits.contains(&state[index]))
            .collect();
        if next.is_empty() && !waits && !short.is_empty() {
            let places: Vec<String> = (0..state.len()).map(|index| place(index, state[index])).collect();
            let stuck: Vec<String> = (short.iter())
                .map(|&index| format!("`{}`", model.label(layout.members[index].graph)))
                .collect();
            return Err(error(
                model.vertices[composition.0].range,
                format!(
                    "the composition can stop with {}, where no member can move and {} {} not at an exit",
                    places.join(" and "),
                    stuck.join(" and "),
                    if stuck.len() == 1 { "is" } else { "are" }
                ),
            ));
        }
        for after in next {
            if seen.len() < COMPOSITION_STATES && seen.insert(after.clone(), ()).is_none() {
                queue.push_back(after);
            }
        }
    }
    Ok(())
}

/// The built-in kinds.
///
/// Each is a type that implements the [traits](crate::traits) it has and states the
/// rest about itself as data. A kind is extended by its type, and reads as a
/// [`KindDef`](crate::KindDef) through `into`.
pub mod kinds {
    /// An action whose provider validates and advances its own clock domain.
    /// Ordinary actions leave clock resets to the surrounding keeper.
    #[derive(Clone, Copy, Debug)]
    pub struct ClockTransition;

    use crate::ext::{JoinBuilder, edge, join, split, vertex};
    use crate::model::{
        Acyclic, Connectivity, Construct, Direction, EdgeId, EdgeKind, ElementId, FieldType, Flow, JoinKind, KindDef,
        KindParts, Members, Number, SplitKind, TransitionKind, ValidationStage, Value, VertexId, VertexKind, traits,
    };
    use crate::walking::{self, Enabled, Enabling, Instancing, Routing, Site, Weight};
    use crate::{Check, Diags, GraphClass};
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::sync::{Arc, LazyLock};

    // declares a built-in kind as a type, the traits it implements, and how it is made
    macro_rules! built_in {
        ($(#[$doc:meta])* $name:ident: $($implements:ident),+ => $built:ident, $make:expr) => {
            $(#[$doc])*
            #[derive(Debug, Clone, Copy)]
            pub struct $name;
            $(impl traits::$implements for $name {})+
            impl From<$name> for $built {
                fn from(_: $name) -> $built {
                    static BUILT: LazyLock<$built> = LazyLock::new(|| $make);
                    BUILT.clone()
                }
            }
            impl From<$name> for KindDef {
                fn from(kind: $name) -> KindDef {
                    $built::from(kind).into()
                }
            }
        };
    }

    // the properties every join but the root takes, after its own
    fn settling(join: JoinBuilder) -> JoinBuilder {
        join.property("observe", FieldType::String)
            .property("on_failure", FieldType::String)
            .property("on_cancel", FieldType::String)
    }

    built_in!(
        /// The root vertex kind: a vertex with no meaning of its own.
        Vertex: Element, Endpoint => VertexKind,
        {
            let mut parts = KindParts::root(Construct::Vertex);
            parts.endpoint = Some(Arc::new(Vertex));
            VertexKind::new(parts)
        }
    );

    built_in!(
        /// The root edge kind: an edge with no meaning of its own.
        Edge: Endpoint, Connector => EdgeKind,
        {
            let mut parts = KindParts::root(Construct::Edge);
            parts.property("rank", FieldType::Number);
            parts.property("event", FieldType::String);
            parts.property("after", FieldType::Number);
            parts.property("guard", FieldType::Boolean);
            parts.property("weight", FieldType::Number);
            parts.property("max_traversals", FieldType::Number);
            parts.rejects(Flow::Data);
            parts.element = Some(Arc::new(Edge));
            parts.endpoint = Some(Arc::new(Edge));
            parts.connector = Some(Arc::new(Edge));
            EdgeKind::new(parts)
        }
    );

    built_in!(
        /// The root split kind: a split with no meaning of its own.
        Split: Element, Endpoint, Connector, Split => SplitKind,
        {
            let mut parts = KindParts::root(Construct::Split);
            parts.rejects(Flow::Data);
            parts.endpoint = Some(Arc::new(Split));
            parts.connector = Some(Arc::new(Split));
            parts.split = Some(Arc::new(Split));
            SplitKind::new(parts)
        }
    );

    built_in!(
        /// The root join kind: a join with no meaning of its own.
        Join: Element, Endpoint, Connector, Join => JoinKind,
        {
            let mut parts = KindParts::root(Construct::Join);
            parts.rejects(Flow::Data);
            parts.endpoint = Some(Arc::new(Join));
            parts.connector = Some(Arc::new(Join));
            parts.join = Some(Arc::new(Join));
            JoinKind::new(parts)
        }
    );

    const STRUCTURE_PROPERTIES: &[(&str, FieldType)] = &[
        ("validate", FieldType::String),
        ("partition", FieldType::Array),
        ("class", FieldType::Array),
        ("acyclic", FieldType::String),
        ("connected", FieldType::String),
        ("self_loops", FieldType::Boolean),
        ("max_parallel", FieldType::Number),
        ("indegree", FieldType::Object),
        ("outdegree", FieldType::Object),
        ("degree", FieldType::Object),
    ];

    fn graph_kind(name: &str) -> crate::ext::VertexBuilder {
        let mut kind = vertex(name).extends(Vertex);
        for &(key, ty) in STRUCTURE_PROPERTIES {
            kind = kind.property(key, ty);
        }
        kind
    }

    pub(super) fn constrained(cx: &Check<'_>) -> bool {
        STRUCTURE_PROPERTIES.iter().any(|(key, _)| cx.property(key).is_some())
    }

    built_in!(
        /// A vertex containing a graph with its own names and paths.
        Graph: Endpoint => VertexKind,
        graph_kind("graph")
            .summary("A vertex containing locally named paths and exposing fields in its body.")
            .property("rate", FieldType::Any)
            .container(Graph)
            .element(Graph)
            .build()
    );

    built_in!(
        /// A vertex whose members are graphs that step together.
        Composition: Endpoint => VertexKind,
        vertex("composition")
            .extends(Graph)
            .summary("A vertex whose members are graphs walked together as one component, as in interface automata. An action one member emits and another accepts is taken by both at once. Every other edge moves one member. The composition ends when every member is at an exit.")
            .container(Composition)
            .element(Composition)
            .build()
    );

    built_in!(
        /// A nonempty vertex set at the end of a hyperedge.
        Set: Element => VertexKind,
        vertex("set").extends(Vertex).endpoint(Set).rejects(Flow::Data).selection(Set)
            .summary("A set of distinct vertices. Control reaches each member.").build()
    );

    built_in!(
        /// A vertex that selects vertices and edges and constrains their structure.
        Subgraph: Element, Endpoint => VertexKind,
        graph_kind("subgraph")
            .summary("An explicit selection of vertices and edges with structural constraints. Definition checks run during compilation. Materialized checks are mandatory consumer obligations within each materialization group.")
            .rejects(Flow::Data)
            .selection(Subgraph)
            .build()
    );

    built_in!(
        /// A vertex that stands for one relationship among several participants.
        Hyperedge: Endpoint => VertexKind,
        vertex("hyperedge")
            .extends(Vertex)
            .describes(crate::Participants)
            .summary("One multi-party relationship represented by incidence edges. Member incidences form an undirected relationship. Input and output incidences form a directed relationship with at least one of each. Membership does not imply execution.")
            .property("participants", FieldType::Object)
            .property("inputs", FieldType::Object)
            .property("outputs", FieldType::Object)
            .property("unique", FieldType::Boolean)
            .element(Hyperedge)
        .build()
    );

    built_in!(
        /// An explicitly typed set-endpoint edge.
        SetEdge: Endpoint, Connector => EdgeKind,
        edge("hyperedge")
            .extends(Edge)
            .summary("A directed or undirected edge with a vertex set at one or both ends.")
            .element(SetEdge)
            .build()
    );

    impl traits::Element for SetEdge {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let ElementId::Edge(id) = cx.element() else { return Ok(()) };
            if cx.resolved(cx.element()) && !cx.model().is_hyperedge(id) {
                return cx.error("a hyperedge requires a vertex set endpoint");
            }
            Ok(())
        }
    }

    built_in!(
        /// An edge that attaches a participant to a hyperedge.
        Incidence: Endpoint, Connector => EdgeKind,
        edge("incidence")
            .extends(Edge)
            .describes(crate::Membership::Incidence)
            .summary("Undirected membership between one hyperedge and one participant. The role property is member, input or output. Input and output roles describe the direction of the relationship, not execution along the incidence edge.")
            .property("role", FieldType::String)
            .undirected()
            .element(Incidence)
        .build()
    );

    built_in!(
        /// A split that takes its branches once for each item.
        Each: Endpoint, Connector => SplitKind,
        split("each")
            .extends(Split)
            .summary("For each array item, instantiate every listed branch with a distinct target occurrence. Preserve definition identity separately from occurrence identity and group ancestry. The group closes after every contributing occurrence settles.")
            .property("items", FieldType::Array)
            .required()
            .property("concurrency", FieldType::Any)
            .provides("item", FieldType::Any)
            .provides("count", FieldType::Number)
            .provides("index", FieldType::Number)
            .element(Each)
            .split(Each)
        .build()
    );

    built_in!(
        /// A join that folds its arrivals into one value.
        Reduce: Endpoint, Connector => JoinKind,
        settling(
            join("reduce")
                .extends(Join)
                .summary("Fold repeated observations within one group using initial and combine. The combine expression reads context.accumulator and context.arrival.value. Emit once at group closure, or initial for an empty group. The target reads the folded value through context.accumulator and all consumed arrivals through context.arrivals in processing order. Observation mode selects edge arrivals or destination occurrence results.")
                .property("correlate", FieldType::Any)
                .property("initial", FieldType::Any)
                .required()
                .property("combine", FieldType::Any)
                .required()
                .property("order", FieldType::String)
                .provides("accumulator", FieldType::Any)
                .provides("arrivals", FieldType::Array)
                .requires("accumulator", FieldType::Any)
                .requires("arrival", FieldType::Object)
        )
        .element(Reduce)
        .join(Reduce)
        .build()
    );

    built_in!(
        /// The root transition kind: inputs that fire together into a set of outputs.
        Transition: Element, Endpoint, Connector => TransitionKind,
        {
            let mut parts = KindParts::root(Construct::Transition);
            parts.rejects(Flow::Data);
            parts.property("join", FieldType::String);
            parts.last().default = Some(Value::Str("synchronize".into()));
            parts.property("split", FieldType::String);
            parts.last().default = Some(Value::Str("parallel".into()));
            parts.summary("Bracketed inputs enable a firing and bracketed outputs route each firing. The join property names the join kind of the input side and defaults to synchronize. The split property names the split kind of the output side and defaults to parallel.");
            parts.endpoint = Some(Arc::new(Transition));
            parts.connector = Some(Arc::new(Transition));
            TransitionKind::new(parts)
        }
    );

    built_in!(
        /// A join that waits for one arrival from every input.
        Synchronize: Endpoint, Connector, Join => JoinKind,
        settling(
            join("synchronize")
                .extends(Join)
                .summary("Queue arrivals separately for each listed input within a correlation group. Repeatedly consume one arrival from each queue and create a fresh target occurrence. context.arrivals contains edge and value records in declared input order. Missing inputs or unmatched leftovers fail at group closure. Arrivals are consumed once per join, independently of overlapping joins.")
                .property("correlate", FieldType::Any)
                .provides("arrivals", FieldType::Array)
        )
        .element(Synchronize)
        .build()
    );

    built_in!(
        /// A join that passes each arrival on by itself.
        Multimerge: Endpoint, Connector => JoinKind,
        settling(
            join("multimerge")
                .extends(Join)
                .summary("Forward each incoming arrival independently to a fresh target occurrence with its input identity and data preserved. context.arrivals contains that single arrival. Do not wait for other inputs or combine their scopes.")
                .provides("arrivals", FieldType::Array)
        )
        .element(Multimerge)
        .join(Multimerge)
        .build()
    );

    built_in!(
        /// A join that passes the earliest arrival on and ignores the rest.
        Discriminator: Endpoint, Connector => JoinKind,
        settling(
            join("discriminator")
                .extends(Join)
                .property("cancel_remaining", FieldType::Boolean)
                .summary("Emit the earliest arrival within a correlation group to the target, preserving its input identity and data. Emit at most once per group and ignore later arrivals. No arrivals means no emission. context.arrivals contains the winning arrival. This does not implicitly cancel upstream work.")
                .property("correlate", FieldType::Any)
                .provides("arrivals", FieldType::Array)
        )
        .element(Discriminator)
        .join(Discriminator)
        .build()
    );

    built_in!(
        /// A join that waits for a number of its inputs.
        Partial: Endpoint, Connector => JoinKind,
        settling(
            join("partial")
                .extends(Join)
                .property("cancel_remaining", FieldType::Boolean)
                .summary("Emit one grouped arrival after count distinct listed inputs have arrived within a correlation group. Preserve the contributing input identities and data. count is a required constant integer from one through the number of listed inputs. Repeated arrivals from one input count once. Select once per group and ignore later arrivals. An unmet partial fails at closure. context.arrivals lists contributing inputs in declared input order.")
                .property("correlate", FieldType::Any)
                .property("count", FieldType::Number)
                .required()
                .provides("arrivals", FieldType::Array)
        )
        .element(Partial)
        .join(Partial)
        .build()
    );

    built_in!(
        /// An edge that associates two endpoints and nothing more.
        Link: Element, Endpoint, Connector => EdgeKind,
        edge("link")
            .extends(Edge)
            .summary("Directed or undirected adjacency between vertices. Establishes a relationship without prescribing control or data transfer.")
            .build()
    );

    built_in!(
        /// An edge of the control flow graph.
        Control: Element, Endpoint, Connector, Control => EdgeKind,
        edge("control")
            .extends(Edge)
            .property("reset", FieldType::Array)
            .summary("Directed progression from source to target. An eligible traversal advances behavior to the target. It does not imply copying source fields into the target.")
            .directed()
            .control(Control)
            .build()
    );

    built_in!(
        /// An edge of a member of a composition that the member emits or accepts.
        Action: Element, Endpoint, Connector => EdgeKind,
        edge("action")
            .extends(Control)
            .summary("A step a member of a composition takes with another member or with what is outside. The member's kind says whether it emits or accepts the action. An action kind declares body fields, the emitting edge writes them, and they are read through context.actions.")
            .build()
    );

    built_in!(
        /// Cancels work at the target within the current activation.
        Cancels: Element, Connector, Cancel => EdgeKind,
        edge("cancels").extends(Edge).directed().cancel(Cancels)
            .summary("Cancel pending work at a vertex, edge or graph region when execution reaches the source.")
            .build()
    );

    built_in!(
        /// A directed call whose target runs inside the source.
        Calls: Element, Connector, Call => EdgeKind,
        edge("calls").extends(Control)
            .summary("The target runs inside its source and receives the calling parent in context.")
            .provides("parent", FieldType::Object)
            .call(Calls)
            .build()
    );

    built_in!(
        /// Carries control from a graph boundary to an internal vertex.
        Entry: Element, Endpoint, Connector => EdgeKind,
        edge("entry").extends(Control).summary("Start an internal path when control enters its graph.").build()
    );
    built_in!(
        /// Carries control from an internal vertex back to its graph boundary.
        Exit: Element, Endpoint, Connector => EdgeKind,
        edge("exit").extends(Control).summary("Mark the containing graph as having reached an exit.").build()
    );

    built_in!(
        /// An edge that makes its source depend on its target.
        Depends: Element, Endpoint, Connector => EdgeKind,
        edge("depends")
            .extends(Edge)
            .summary("The source depends on the target as a prerequisite. This direction expresses dependency rather than progression. The consumer defines how a prerequisite is satisfied.")
            .directed()
            .build()
    );

    built_in!(
        /// An edge that makes its target a member of its source.
        Contains: Element, Endpoint, Connector => EdgeKind,
        edge("contains")
            .extends(Edge)
            .describes(crate::Membership::Contains)
            .summary("The source structurally contains the target. Membership alone does not activate the target, merge scopes, or impose single-parent tree constraints.")
            .directed()
            .build()
    );

    built_in!(
        /// An edge of the data flow graph.
        Data: Element, Endpoint, Connector, Data => EdgeKind,
        edge("data")
            .extends(Edge)
            .summary("A directed wire connects one giving field to one receiving field. The receiving port can name and configure its wire. A written data edge with the same endpoints can supply its identity. A wire carries the value at the giving field.")
            .directed()
            .data(Data)
        .build()
    );

    built_in!(
        /// A split that takes every branch.
        Parallel: Endpoint, Connector => SplitKind,
        split("parallel")
            .extends(Split)
            .summary("All branches participate. Edge guards are prohibited.")
            .element(Parallel)
            .split(Parallel)
        .build()
    );

    built_in!(
        /// A split that takes every branch whose guard holds.
        Inclusive: Element, Endpoint, Connector, Split => SplitKind,
        split("inclusive")
            .extends(Split)
            .summary("Matching branches participate. Guards are boolean, overlap is permitted, and no default is required.")
            .build()
    );

    built_in!(
        /// A split that takes the one branch whose guard holds.
        Exclusive: Endpoint, Connector => SplitKind,
        split("exclusive")
            .extends(Split)
            .summary("At most one branch participates. Without weights, branch guards must be provably disjoint. If any edge has a weight, every branch needs an explicit nonnegative weight on every edge. Bundled weights must agree. Select among eligible branches by relative weight on each activation.")
            .element(Exclusive)
            .split(Exclusive)
        .build()
    );

    built_in!(
        /// A vertex that holds named values.
        Vars: Endpoint => VertexKind,
        vertex("vars")
            .extends(Vertex)
            .summary("A vertex of named expression bindings. The evaluate property accepts lazy or eager. Evaluation lifetime is a consumer concern.")
            .property("evaluate", FieldType::String)
            .element(Vars)
        .build()
    );

    impl traits::Split for Parallel {
        fn route(&self, _: &Site<'_>) -> Routing {
            Routing::All
        }
    }

    fn has_weights(site: &Site<'_>) -> bool {
        let ElementId::Split(id) = site.element() else { return false };
        site.model().splits[id.0]
            .branches
            .iter()
            .flatten()
            .any(|edge| site.at(ElementId::Edge(*edge)).property("weight").is_some())
    }

    impl traits::Split for Exclusive {
        fn route(&self, site: &Site<'_>) -> Routing {
            if !has_weights(site) {
                return Routing::Where {
                    conditions: walking::conditions(site),
                    disjoint: true,
                };
            }
            let ElementId::Split(id) = site.element() else {
                unreachable!()
            };
            let property = |edge: &EdgeId, name: &str| site.at(ElementId::Edge(*edge)).property(name);
            Routing::OneOf(
                (site.model().splits[id.0].branches.iter())
                    .map(|branch| Weight {
                        weights: branch.iter().filter_map(|edge| property(edge, "weight")).collect(),
                        guard: branch.iter().filter_map(|edge| property(edge, "guard")).collect(),
                    })
                    .collect(),
            )
        }
    }

    impl traits::Split for Each {
        fn route(&self, _: &Site<'_>) -> Routing {
            Routing::All
        }

        fn instances(&self, site: &Site<'_>) -> Option<Instancing> {
            site.property("items").map(Instancing::Collection)
        }
    }

    impl traits::Join for Multimerge {
        fn enabled(&self, site: &Site<'_>) -> Enabled {
            walking::enabled_by(site, Enabling::Each)
        }
    }

    impl traits::Join for Discriminator {
        fn enabled(&self, site: &Site<'_>) -> Enabled {
            walking::enabled_by(site, Enabling::First)
        }
    }

    impl traits::Join for Partial {
        fn enabled(&self, site: &Site<'_>) -> Enabled {
            // the check of the kind requires a count
            match site.property("count") {
                Some(count) => walking::enabled_by(site, Enabling::Count(count)),
                None => walking::enabled(site),
            }
        }
    }

    impl traits::Join for Reduce {
        fn enabled(&self, site: &Site<'_>) -> Enabled {
            // the check of the kind requires both
            let (Some(initial), Some(combine)) = (site.property("initial"), site.property("combine")) else {
                return walking::enabled(site);
            };
            let arrival = matches!(site.value("order"), Some(Value::Str(order)) if order == "arrival");
            walking::enabled_by(
                site,
                Enabling::Fold {
                    initial,
                    combine,
                    arrival,
                },
            )
        }
    }

    // every check runs, and what each rejects is reported together
    fn every(checks: impl IntoIterator<Item = Result<(), Diags>>) -> Result<(), Diags> {
        let errors: Diags = checks.into_iter().filter_map(Result::err).flatten().collect();
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    impl traits::Element for Edge {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let guard = match cx.binding("guard") {
                Some(guard) => cx.condition(guard),
                None => Ok(()),
            };
            let limit = match cx.property("max_traversals") {
                Some(_) if cx.kind().control().is_none() => cx.error("max_traversals requires a control edge"),
                Some(limit) => cx.typed(limit, FieldType::Number).and_then(|()| {
                    if cx.constant(limit) {
                        cx.count(limit, "max_traversals")?;
                    }
                    Ok(())
                }),
                None => Ok(()),
            };
            let rank = match cx.property("rank") {
                None | Some(Value::Num(Number::Int(_))) => Ok(()),
                Some(_) => cx.error("edge rank requires a constant integer"),
            };
            let delay = match cx.property("after") {
                Some(_) if cx.kind().call().is_some() => {
                    cx.error("after waits for source completion, but a call runs inside its source")
                }
                Some(Value::Num(Number::Int(seconds))) if *seconds < 0 => cx.error("after requires nonnegative seconds"),
                Some(Value::Num(Number::Float(seconds))) if !seconds.is_finite() || *seconds < 0.0 => {
                    cx.error("after requires finite nonnegative seconds")
                }
                _ => Ok(()),
            };
            if let Some(reset) = cx.binding("reset")
                && cx.kind().derives(Control)
                && cx.kind().detail::<ClockTransition>().is_none()
            {
                let model = cx.model();
                let holders = std::iter::successors(Some(cx.element()), |at| {
                    model.containers.get(at).copied().map(ElementId::Vertex)
                });
                if cx.kind().derives(Action)
                    || cx.kind().call().is_some()
                    || !holders
                        .skip(1)
                        .any(|holder| model.kind_of(holder).container().is_some_and(|kind| kind.keeps()))
                {
                    return cx.error_at(reset.range, "`reset` belongs on an internal control edge of a keeper's graph");
                }
            }
            every([guard, limit, rank, delay])
        }
    }

    // the hyperedge an incidence attaches to, its participant, and the role it gives
    fn incidence<'a>(cx: &Check<'a>) -> Result<(VertexId, VertexId, &'a str), Diags> {
        let ElementId::Edge(id) = cx.element() else {
            return cx.error("incidence is an edge");
        };
        let edge = &cx.model().edges[id.0];
        let attaches = |end: ElementId| cx.model().kind_of(end).derives(Hyperedge);
        let (Some(source), Some(target)) = (edge.source.vertex(), edge.target.vertex()) else {
            return cx.error("incidence requires vertex endpoints");
        };
        let (left, right) = (attaches(edge.source), attaches(edge.target));
        if left == right {
            return cx.error("incidence requires exactly one hyperedge endpoint");
        }
        let role = cx.choice("role", "member", &["member", "input", "output"])?;
        Ok(if left {
            (source, target, role)
        } else {
            (target, source, role)
        })
    }

    impl traits::Element for Incidence {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            // an incidence with an unresolved end already reported it
            if !cx.resolved(cx.element()) {
                return Ok(());
            }
            incidence(cx).map(drop)
        }
    }

    impl traits::Element for Hyperedge {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let ElementId::Vertex(id) = cx.element() else { return Ok(()) };
            let model = cx.model();
            let mut entries = Vec::new();
            for index in 0..model.edges.len() {
                let edge = ElementId::Edge(EdgeId(index));
                if !model.kind_of(edge).derives(Incidence) {
                    continue;
                }
                // one incidence that cannot be attributed would make every count wrong
                if !cx.passed(edge) || !cx.resolved(edge) {
                    return Ok(());
                }
                let Ok((hyperedge, participant, role)) = incidence(&cx.at(edge)) else {
                    return Ok(());
                };
                if hyperedge == id {
                    entries.push((participant, role));
                }
            }
            let inputs = entries.iter().filter(|(_, role)| *role == "input").count();
            let outputs = entries.iter().filter(|(_, role)| *role == "output").count();
            let directed = if inputs + outputs > 0 && (inputs == 0 || outputs == 0 || inputs + outputs != entries.len()) {
                cx.error("directed hyperedges require input and output incidences without member roles")
            } else {
                Ok(())
            };
            let unique = cx.boolean("unique", true).and_then(|unique| {
                let mut seen = HashSet::new();
                if unique && entries.iter().any(|entry| !seen.insert(entry)) {
                    return cx.error("duplicate hyperedge participant in the same role");
                }
                Ok(())
            });
            let bounded = [("participants", entries.len()), ("inputs", inputs), ("outputs", outputs)].map(|(name, count)| {
                cx.bounds(name).and_then(|bounds| {
                    if !bounds.allows(count) {
                        return cx.error(format!("hyperedge violates {name} bounds"));
                    }
                    Ok(())
                })
            });
            every([directed, unique].into_iter().chain(bounded))
        }
    }

    impl traits::Container for Graph {
        fn entries(&self, site: &Site<'_>) -> Vec<EdgeId> {
            site.model()
                .edges
                .iter()
                .enumerate()
                .filter(|(_, e)| e.source == site.element() && e.def.derives(Entry))
                .map(|(i, _)| EdgeId(i))
                .collect()
        }
        fn exits(&self, site: &Site<'_>) -> Vec<EdgeId> {
            site.model()
                .edges
                .iter()
                .enumerate()
                .filter(|(_, e)| e.target == site.element() && e.def.derives(Exit))
                .map(|(i, _)| EdgeId(i))
                .collect()
        }
    }

    // the members of a composition start by themselves, so the composition has no entry and no exit of its own
    impl traits::Container for Composition {
        fn entries(&self, _: &Site<'_>) -> Vec<EdgeId> {
            Vec::new()
        }
        fn composes(&self) -> bool {
            true
        }
        fn exits(&self, _: &Site<'_>) -> Vec<EdgeId> {
            Vec::new()
        }
    }

    impl traits::Element for Composition {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let ElementId::Vertex(vertex) = cx.element() else {
                return Ok(());
            };
            super::check_composition(cx.model(), vertex)
        }
    }

    impl traits::Element for Graph {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let ElementId::Vertex(_) = cx.element() else { return Ok(()) };
            if cx.kind().derives(Composition) {
                return Ok(());
            }
            let site = crate::walking::Site::new(cx.model(), cx.element());
            let container = cx.kind();
            let container = container.container().unwrap();
            if let Some(join) = cx.model().joins.iter().find(|join| join.target == cx.element())
                && container.entries(&site).is_empty()
            {
                return cx.error_at(join.range, "a graph receiving control needs an entry");
            }
            for edge in &cx.model().edges {
                if edge.def.control().is_none()
                    || (edge.source == cx.element() && edge.def.derives(Entry))
                    || (edge.target == cx.element() && edge.def.derives(Exit))
                {
                    continue;
                }
                if edge.target == cx.element() && container.entries(&site).is_empty() {
                    return cx.error_at(edge.range, "a graph receiving control needs an entry");
                }
                if edge.source == cx.element() && container.exits(&site).is_empty() {
                    return cx.error_at(edge.range, "a graph sending control needs an exit");
                }
            }
            Ok(())
        }
    }

    impl traits::Endpoint for Set {
        fn arrive(&self, _: &Site<'_>) -> crate::walking::Arrival {
            crate::walking::Arrival::Members
        }
    }

    impl traits::Selection for Set {
        fn members(&self, cx: &Check<'_>) -> Result<Members, Diags> {
            members(cx)
        }
    }

    impl traits::Selection for Subgraph {
        fn members(&self, cx: &Check<'_>) -> Result<Members, Diags> {
            members(cx)
        }
    }

    impl traits::Element for Vars {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            match cx.binding("evaluate") {
                Some(binding) if !matches!(&binding.value, Value::Str(value) if value == "lazy" || value == "eager") => {
                    cx.error_at(binding.range, "vars evaluate must be `lazy` or `eager`")
                }
                _ => Ok(()),
            }
        }
    }

    // the branches of the split under check, each a list of edges
    fn branches<'a>(cx: &Check<'a>) -> &'a [Vec<EdgeId>] {
        match cx.element() {
            ElementId::Split(id) => &cx.model().splits[id.0].branches,
            _ => &[],
        }
    }

    // a split that takes every branch each time has no use for a guard on one
    fn unguarded(cx: &Check<'_>) -> Result<(), Diags> {
        every(branches(cx).iter().flatten().map(|edge| {
            let branch = cx.at(ElementId::Edge(*edge));
            if cx.passed(branch.element()) && branch.property("guard").is_some() {
                return branch.error("each and repeat run every listed branch and do not allow branch guards");
            }
            Ok(())
        }))
    }

    impl traits::Element for Parallel {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            every(
                branches(cx)
                    .iter()
                    .flatten()
                    .map(|edge| match cx.at(ElementId::Edge(*edge)).binding("guard") {
                        Some(guard) => cx.error_at(guard.range, "parallel split branches cannot have guards"),
                        None => Ok(()),
                    }),
            )
        }
    }

    impl traits::Element for Exclusive {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            if has_weights(&Site::new(cx.model(), cx.element())) {
                return check_weights(cx);
            }
            let branches = branches(cx);
            let guard = |edge: EdgeId| {
                (cx.at(ElementId::Edge(edge)).binding("guard"))
                    .map(|binding| binding.value.clone())
                    .unwrap_or(Value::Bool(true))
            };
            let mut checks = Vec::new();
            for i in 0..branches.len() {
                for j in i + 1..branches.len() {
                    for left in &branches[i] {
                        for right in &branches[j] {
                            // a guard that failed to lower cannot be compared
                            if [left, right].iter().any(|edge| !cx.passed(ElementId::Edge(**edge))) {
                                continue;
                            }
                            if !cx.disjoint(&guard(*left), &guard(*right)) {
                                checks.push(cx.error_at(
                                    cx.model().edges[right.0].range,
                                    "exclusive split guards overlap or cannot be proven disjoint",
                                ));
                            }
                        }
                    }
                }
            }
            every(checks)
        }
    }

    impl traits::Element for Each {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let items = cx.required("items").and_then(|items| {
                cx.typed(items, FieldType::Array)?;
                // a number at a time, or all of them
                if !matches!(cx.property("concurrency"), Some(Value::Str(all)) if all == "all") {
                    cx.positive_count("concurrency", None)?;
                }
                Ok(())
            });
            every([items, unguarded(cx)])
        }
    }

    fn check_weights(cx: &Check<'_>) -> Result<(), Diags> {
        let mut checks = Vec::new();
        if cx.property("count").is_some() {
            checks.push(cx.error("a weighted exclusive split selects one branch and does not accept count"));
        }
        for branch in branches(cx) {
            let mut branch_weight = None;
            for edge in branch {
                let edge = cx.at(ElementId::Edge(*edge));
                if !cx.passed(edge.element()) {
                    continue;
                }
                let weight = match edge.property("weight") {
                    None => {
                        checks.push(edge.error("weighted branches require an explicit weight"));
                        continue;
                    }
                    Some(Value::Num(Number::Int(value))) => Some(*value as f64),
                    Some(Value::Num(Number::Float(value))) => Some(*value),
                    Some(value) if !cx.constant(value) => None,
                    _ => {
                        checks.push(edge.error("weighted branch weight must be a nonnegative number"));
                        continue;
                    }
                };
                if let Some(weight) = weight {
                    if !weight.is_finite() || weight < 0.0 {
                        checks.push(edge.error("weighted branch weight must be finite and nonnegative"));
                        continue;
                    }
                    if branch_weight.is_some_and(|previous| previous != weight) {
                        checks.push(edge.error("all edges in a weighted branch must have the same weight"));
                        continue;
                    }
                    branch_weight = Some(weight);
                }
            }
        }
        every(checks)
    }

    // what every join but the root holds to: distinct inputs, and how it observes and settles
    fn settles(cx: &Check<'_>) -> Result<(), Diags> {
        let distinct = match cx.element() {
            ElementId::Join(id) if cx.resolved(cx.element()) => {
                let inputs = &cx.model().joins[id.0].inputs;
                let distinct: HashSet<_> = inputs.iter().collect();
                if distinct.len() == inputs.len() {
                    Ok(())
                } else {
                    cx.error("built-in join inputs must reference distinct edges")
                }
            }
            _ => Ok(()),
        };
        every([
            distinct,
            cx.choice("observe", "arrival", &["arrival", "result"]).map(drop),
            cx.choice("on_failure", "fail", &["fail", "skip"]).map(drop),
            cx.choice("on_cancel", "fail", &["fail", "skip"]).map(drop),
        ])
    }

    impl traits::Element for Synchronize {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            settles(cx)
        }
    }

    impl traits::Element for Multimerge {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            settles(cx)
        }
    }

    impl traits::Element for Discriminator {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            settles(cx)
        }
    }

    impl traits::Element for Partial {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            let inputs = match cx.element() {
                ElementId::Join(id) => cx.model().joins[id.0].inputs.len(),
                _ => 0,
            };
            let count = match cx.binding("count") {
                // an unresolved join has no inputs to count against
                _ if !cx.resolved(cx.element()) => Ok(()),
                Some(binding) => match &binding.value {
                    Value::Num(Number::Int(count))
                        if *count >= 1 && usize::try_from(*count).is_ok_and(|count| count <= inputs) =>
                    {
                        Ok(())
                    }
                    _ => cx.error_at(
                        binding.range,
                        "partial join count must be a constant integer from one through the number of inputs",
                    ),
                },
                None => cx.error("partial join requires a count property"),
            };
            every([settles(cx), count])
        }
    }

    impl traits::Element for Reduce {
        fn check(&self, cx: &Check<'_>) -> Result<(), Diags> {
            every([
                settles(cx),
                cx.required("initial").map(drop),
                cx.required("combine").map(drop),
                cx.choice("order", "source", &["source", "arrival"]).map(drop),
            ])
        }
    }

    fn members(cx: &Check<'_>) -> Result<Members, Diags> {
        let ElementId::Vertex(id) = cx.element() else {
            return cx.error("only a vertex can select subgraph members");
        };
        Ok(cx.model().vertices[id.0].members.clone())
    }

    fn names_property(cx: &Check<'_>, key: &str) -> Result<Vec<String>, Diags> {
        let Some(value) = cx.property(key) else {
            return Ok(Vec::new());
        };
        let Value::Array(array) = value else {
            return cx.error(format!("{key} requires a list of names"));
        };
        let mut names = Vec::new();
        for item in &array.elem {
            let crate::ArrayElem::Item(Value::Str(name)) = item else {
                return cx.error(format!("{key} requires constant names"));
            };
            if names.contains(name) {
                return cx.error(format!("duplicate name `{name}` in {key}"));
            }
            names.push(name.clone());
        }
        if names.is_empty() {
            return cx.error(format!("{key} requires at least one name"));
        }
        Ok(names)
    }

    fn graph_classes(cx: &Check<'_>, parts: usize) -> Result<Vec<GraphClass>, Diags> {
        use GraphClass::*;
        let Some(value) = cx.property("class") else {
            return Ok(Vec::new());
        };
        let Value::Array(entries) = value else {
            return cx.error("class requires a constant list of predicates");
        };
        if entries.elem.is_empty() {
            return cx.error("class requires at least one predicate");
        }
        let parts = parts as u64;
        let mut classes = Vec::new();
        for entry in &entries.elem {
            let crate::ArrayElem::Item(entry) = entry else {
                return cx.error("class requires constant predicates");
            };
            let (mut kind, mut on, mut k) = (None, None, None);
            match cx.follow(entry) {
                Value::Str(name) => kind = Some(name.as_str()),
                Value::Object(object) => {
                    for field in &object.elem {
                        match (field.key.as_str(), cx.follow(&field.value)) {
                            ("kind", Value::Str(name)) => kind = Some(name),
                            ("on", Value::Str(name)) => on = Some(name.as_str()),
                            ("k", Value::Num(Number::Int(value))) if *value > 0 => {
                                k = Some(*value as u64);
                            }
                            ("k", _) => return cx.error("multipartite k must be a positive integer"),
                            _ => return cx.error(format!("invalid graph class field `{}`", field.key)),
                        }
                    }
                }
                _ => return cx.error("class requires a name or a predicate object"),
            }
            let Some(kind) = kind else {
                return cx.error("a class object requires kind");
            };
            if on.is_some() && !(kind == "complete" && on == Some("underlying-simple")) {
                return cx.error(format!("unsupported projection for {kind}"));
            }
            if k.is_some() && kind != "multipartite" {
                return cx.error("only multipartite accepts k");
            }
            let class = match kind {
                "tree" => Tree,
                "forest" => Forest,
                "dag" => Dag,
                "simple" => Simple,
                "complete" if on.is_some() => UnderlyingComplete,
                "complete" => Complete,
                "complete-digraph" => CompleteDigraph,
                "bipartite" if parts == 0 || parts == 2 => Bipartite,
                "bipartite" => return cx.error("bipartite requires two supplied parts"),
                "multipartite" if parts > 0 && k.is_some_and(|k| k != parts) => {
                    return cx.error("multipartite k must agree with the supplied parts");
                }
                "multipartite" if parts > 0 || k.is_some() => Multipartite(k.unwrap_or(parts)),
                "multipartite" => return cx.error("multipartite requires k or supplied parts"),
                _ => return cx.error(format!("unknown graph class `{kind}`")),
            };
            if classes.contains(&class) {
                return cx.error(format!("duplicate {kind} predicate"));
            }
            classes.push(class);
        }
        Ok(classes)
    }

    // An unresolved edge already has a diagnostic.
    pub(super) fn subgraph(cx: &Check<'_>, vertex: VertexId) -> Result<Option<crate::Subgraph>, Diags> {
        let Members { vertices, mut edges } = members(cx)?;
        if cx.kind().container().is_some() {
            edges.retain(|id| {
                let def = &cx.model().edges[id.0].def;
                !def.derives(Entry) && !def.derives(Exit)
            });
        }
        if edges.iter().any(|id| !cx.resolved(ElementId::Edge(*id))) {
            return Ok(None);
        }
        let partition = names_property(cx, "partition")?;
        for name in &partition {
            if named(Construct::Vertex, name).is_none()
                && !cx
                    .model()
                    .kind_names
                    .get(name)
                    .is_some_and(|id| cx.model().kinds[id.0].construct == Construct::Vertex)
            {
                return cx.error(format!("unknown vertex kind `{name}` in partition"));
            }
        }
        let classes = graph_classes(cx, partition.len())?;
        let predicate = classes.first().map(|class| class.name()).or_else(|| {
            STRUCTURE_PROPERTIES
                .iter()
                .map(|(key, _)| *key)
                .find(|key| *key != "validate" && cx.property(key).is_some())
        });
        let members: HashSet<_> = vertices.iter().copied().collect();
        for id in &edges {
            let edge = &cx.model().edges[id.0];
            if let Some(predicate) = predicate
                && (cx.model().is_hyperedge(*id) || edge.source.vertex().is_none() || edge.target.vertex().is_none())
            {
                let name = edge.name.as_deref().unwrap_or(&edge.kind);
                return cx.error_at(
                    edge.range,
                    format!("{predicate} requires binary edges between vertices, offending edge `{name}`"),
                );
            }
            if !edge.source.vertex().is_some_and(|vertex| members.contains(&vertex))
                || !edge.target.vertex().is_some_and(|vertex| members.contains(&vertex))
            {
                return cx.error("both endpoints of a selected edge must be subgraph members");
            }
        }
        let subgraph = crate::Subgraph {
            classes,
            partition,
            vertex,
            vertices,
            edges,
            validate: match cx.choice("validate", "definition", &["definition", "materialized", "both"])? {
                "definition" => ValidationStage::Definition,
                "materialized" => ValidationStage::Materialized,
                _ => ValidationStage::Both,
            },
            acyclic: match cx.choice("acyclic", "none", &["none", "directed", "underlying"])? {
                "directed" => Acyclic::Directed,
                "underlying" => Acyclic::Underlying,
                _ => Acyclic::None,
            },
            connected: match cx.choice("connected", "none", &["none", "weak", "strong"])? {
                "weak" => Connectivity::Weak,
                "strong" => Connectivity::Strong,
                _ => Connectivity::None,
            },
            self_loops: cx.boolean("self_loops", true)?,
            max_parallel: cx
                .property("max_parallel")
                .map(|value| cx.count(value, "max_parallel"))
                .transpose()?,
            indegree: cx.bounds("indegree")?,
            outdegree: cx.bounds("outdegree")?,
            degree: cx.bounds("degree")?,
        };
        if subgraph.validate != ValidationStage::Materialized {
            structure(cx, &subgraph)?;
        }
        Ok(Some(subgraph))
    }

    fn colorable(adj: &[Vec<usize>], k: u64) -> bool {
        if adj.iter().enumerate().any(|(i, neighbors)| neighbors.contains(&i)) {
            return false;
        }
        if k >= adj.len() as u64 {
            return true;
        }
        let mut colors = vec![0; adj.len()];
        for start in 0..adj.len() {
            if colors[start] != 0 {
                continue;
            }
            // Try two colors while collecting this connected component.
            let mut component = vec![start];
            colors[start] = 1;
            let mut bipartite = true;
            let mut i = 0;
            while i < component.len() {
                let v = component[i];
                for &w in &adj[v] {
                    if colors[w] == 0 {
                        colors[w] = 3 - colors[v];
                        component.push(w);
                    } else if colors[w] == colors[v] {
                        bipartite = false;
                    }
                }
                i += 1;
            }
            if k == 1 && component.len() > 1 {
                return false;
            }
            if bipartite || k >= component.len() as u64 {
                continue;
            }
            if k == 2 {
                return false;
            }
            // Introduce colors in order so renaming an assignment never repeats the search.
            component.sort_by_key(|v| std::cmp::Reverse(adj[*v].len()));
            for &v in &component {
                colors[v] = 0;
            }
            colors[component[0]] = 1;
            let mut used = vec![1; component.len()];
            let mut i = 1;
            while i < component.len() {
                let v = component[i];
                let limit = k.min(used[i - 1] + 1);
                if let Some(color) = (colors[v] + 1..=limit).find(|c| adj[v].iter().all(|w| colors[*w] != *c)) {
                    colors[v] = color;
                    used[i] = used[i - 1].max(color);
                    i += 1;
                } else {
                    colors[v] = 0;
                    if i == 1 {
                        return false;
                    }
                    i -= 1;
                }
            }
        }
        true
    }

    pub(super) fn structure(cx: &Check<'_>, subgraph: &crate::Subgraph) -> Result<(), Diags> {
        let positions: HashMap<_, _> = subgraph.vertices.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let n = positions.len();
        let class = |class| subgraph.classes.contains(&class);
        let directed = subgraph.acyclic == Acyclic::Directed || class(GraphClass::Dag);
        let underlying = subgraph.acyclic == Acyclic::Underlying || class(GraphClass::Tree) || class(GraphClass::Forest);
        let simple = class(GraphClass::Simple);
        let independent = subgraph
            .classes
            .iter()
            .any(|c| matches!(c, GraphClass::Bipartite | GraphClass::Multipartite(_)));
        let mut groups = Vec::new();
        if !subgraph.partition.is_empty() {
            for id in &subgraph.vertices {
                let vertex = &cx.model().vertices[id.0];
                let mut found = subgraph.partition.iter().filter(|name| vertex.def.derives_name(name));
                let group = found.next();
                if group.is_none() || found.next().is_some() {
                    return cx.error_at(vertex.range, "a partition vertex must belong to exactly one listed kind");
                }
                groups.push(group.unwrap());
            }
        }
        let mut outgoing = vec![0; n];
        let mut incoming = vec![0; n];
        let mut degree = vec![0; n];
        let mut forward = vec![Vec::new(); n];
        let mut reverse = vec![Vec::new(); n];
        let mut weak = vec![Vec::new(); n];
        let mut pairs = BTreeMap::new();
        let mut parents: Vec<_> = (0..n).collect();
        fn root(parents: &mut [usize], mut i: usize) -> usize {
            while parents[i] != i {
                parents[i] = parents[parents[i]];
                i = parents[i];
            }
            i
        }
        for id in &subgraph.edges {
            let edge = &cx.model().edges[id.0];
            let a = positions[&edge.source.vertex_end()];
            let b = positions[&edge.target.vertex_end()];
            if independent && !groups.is_empty() && groups[a] == groups[b] {
                return cx.error_at(edge.range, "a partition edge must connect different groups");
            }
            if (!subgraph.self_loops || simple) && a == b {
                return cx.error("subgraph prohibits self-loops");
            }
            let pair = if edge.direction == Direction::Undirected && a > b {
                (b, a)
            } else {
                (a, b)
            };
            let count = pairs.entry((edge.direction, pair)).or_insert(0);
            *count += 1;
            if (simple && *count > 1) || subgraph.max_parallel.is_some_and(|max| *count > max) {
                return cx.error("subgraph exceeds max_parallel");
            }
            forward[a].push(b);
            reverse[b].push(a);
            weak[a].push(b);
            weak[b].push(a);
            degree[a] += 1;
            degree[b] += 1;
            if edge.direction == Direction::Directed {
                outgoing[a] += 1;
                incoming[b] += 1;
            } else {
                if directed {
                    return cx.error("directed acyclicity requires directed selected edges");
                }
                forward[b].push(a);
                reverse[a].push(b);
            }
            if underlying {
                let a = root(&mut parents, a);
                let b = root(&mut parents, b);
                if a == b {
                    return cx.error("subgraph contains an underlying cycle");
                }
                parents[a] = b;
            }
        }
        for (name, values, bounds) in [
            ("indegree", &incoming, subgraph.indegree),
            ("outdegree", &outgoing, subgraph.outdegree),
            ("degree", &degree, subgraph.degree),
        ] {
            if values.iter().any(|value| !bounds.allows(*value)) {
                return cx.error(format!("subgraph violates {name} bounds"));
            }
        }
        if directed {
            let mut remaining = incoming;
            let mut pending: Vec<_> = remaining
                .iter()
                .enumerate()
                .filter_map(|(i, count)| (*count == 0).then_some(i))
                .collect();
            let mut visited = 0;
            while let Some(i) = pending.pop() {
                visited += 1;
                for next in &forward[i] {
                    remaining[*next] -= 1;
                    if remaining[*next] == 0 {
                        pending.push(*next);
                    }
                }
            }
            if visited != n {
                return cx.error("subgraph contains a directed cycle");
            }
        }
        fn connected(adj: &[Vec<usize>]) -> bool {
            if adj.is_empty() {
                return false;
            }
            let mut seen = vec![false; adj.len()];
            let mut pending = vec![0];
            while let Some(i) = pending.pop() {
                if !seen[i] {
                    seen[i] = true;
                    pending.extend(&adj[i]);
                }
            }
            seen.into_iter().all(|seen| seen)
        }
        let valid = match subgraph.connected {
            Connectivity::None => true,
            Connectivity::Weak => connected(&weak),
            Connectivity::Strong => connected(&forward) && connected(&reverse),
        };
        for predicate in &subgraph.classes {
            let ok = match predicate {
                GraphClass::Complete | GraphClass::CompleteDigraph => {
                    let direction = if *predicate == GraphClass::CompleteDigraph {
                        Direction::Directed
                    } else {
                        Direction::Undirected
                    };
                    pairs
                        .iter()
                        .all(|((dir, (a, b)), count)| *dir == direction && a != b && *count == 1)
                        && forward.iter().all(|neighbors| neighbors.len() == n - 1)
                }
                GraphClass::UnderlyingComplete => weak
                    .iter()
                    .enumerate()
                    .all(|(i, adj)| adj.iter().copied().filter(|j| i != *j).collect::<HashSet<_>>().len() == n - 1),
                GraphClass::Bipartite if groups.is_empty() => colorable(&weak, 2),
                GraphClass::Multipartite(k) if groups.is_empty() => colorable(&weak, *k),
                _ => true,
            };
            if !ok {
                return cx.error(format!("selection does not satisfy the {} graph class", predicate.name()));
            }
        }
        if !valid || (class(GraphClass::Tree) && !connected(&weak)) {
            return cx.error("subgraph does not satisfy connected policy");
        }
        Ok(())
    }

    static ALL: LazyLock<Vec<KindDef>> = LazyLock::new(|| {
        vec![
            Vertex.into(),
            Edge.into(),
            Split.into(),
            Join.into(),
            Transition.into(),
            Graph.into(),
            Composition.into(),
            Set.into(),
            Subgraph.into(),
            Hyperedge.into(),
            SetEdge.into(),
            Incidence.into(),
            Each.into(),
            Reduce.into(),
            Synchronize.into(),
            Multimerge.into(),
            Discriminator.into(),
            Partial.into(),
            Link.into(),
            Control.into(),
            Action.into(),
            Calls.into(),
            Cancels.into(),
            Entry.into(),
            Exit.into(),
            Depends.into(),
            Contains.into(),
            Data.into(),
            Parallel.into(),
            Inclusive.into(),
            Exclusive.into(),
            Vars.into(),
        ]
    });

    /// Every built-in kind: the five roots, then the rest in the order of the language reference.
    pub fn all() -> Vec<KindDef> {
        ALL.clone()
    }

    /// The built-in kind a name means within a construct.
    pub fn named(construct: Construct, name: &str) -> Option<KindDef> {
        ALL.iter()
            .find(|kind| kind.description().construct == construct && kind.name() == name)
            .cloned()
    }

    /// The built-in kind a kind is or extends: the nearest one the language defines.
    pub fn built_in(kind: &KindDef) -> KindDef {
        let mut kind = kind;
        while !ALL.contains(kind) {
            match kind.base() {
                Some(base) => kind = base,
                None => break,
            }
        }
        kind.clone()
    }

    /// The root kind of a construct.
    pub fn root(construct: Construct) -> KindDef {
        match construct {
            Construct::Vertex => Vertex.into(),
            Construct::Edge => Edge.into(),
            Construct::Split => Split.into(),
            Construct::Join => Join.into(),
            Construct::Transition => Transition.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(schemas: &[FieldSchema]) -> Vec<(&str, FieldType, bool)> {
        schemas
            .iter()
            .map(|schema| (schema.name.as_str(), schema.ty, schema.required))
            .collect()
    }

    #[test]
    fn built_in_kinds_have_the_root_and_direction_of_their_construct() {
        for kind in kinds::all() {
            let description = kind.description();
            assert_eq!(description.direction.is_some(), description.construct == Construct::Edge);
            assert!(description.fields.is_empty() && description.open);
            let root = kinds::root(description.construct);
            assert_eq!(kind.base().is_none(), kind == root);
            assert!(kind.derives(root));
            assert_eq!(kinds::built_in(&kind), kind);
        }
    }

    #[test]
    fn kinds_have_the_traits_of_their_building_block() {
        for kind in kinds::all() {
            let name = kind.name();
            let construct = kind.description().construct;
            assert!(kind.endpoint().is_some(), "{name}");
            assert_eq!(kind.connector().is_some(), construct != Construct::Vertex, "{name}");
            assert_eq!(kind.split().is_some(), construct == Construct::Split, "{name}");
            assert_eq!(kind.join().is_some(), construct == Construct::Join, "{name}");
            assert_eq!(kind.control().is_some(), kind.derives(kinds::Control), "{name}");
            assert_eq!(kind.data().is_some(), kind.derives(kinds::Data), "{name}");
            assert_eq!(kind.call().is_some(), kind.derives(kinds::Calls), "{name}");
        }
    }

    #[test]
    fn kinds_reject_the_flows_that_cannot_arrive() {
        for kind in kinds::all() {
            let name = kind.name();
            // a value lands in a field, so only a vertex that is not a selection takes data
            let takes_data = kind.description().construct == Construct::Vertex && kind.selection().is_none();
            assert_eq!(kind.accepts(Flow::Data), takes_data, "{name}");
            assert!(kind.accepts(Flow::Control) && kind.accepts(Flow::Call), "{name}");
        }
    }

    #[test]
    fn an_authored_kind_is_made_from_its_base() {
        let source = "+(task:vertex{priority: {type: \"number\"}} {title: {type: \"string\"}});\n\
                      +(urgent:vertex)-|:extends|->(task);\n\
                      +(hands:edge{direction: \"directed\"})-|:extends|->(control);\n\
                      (a:urgent{priority: 1} {title: \"x\"})-|:hands|->(b:vars);";
        let model = crate::semantics::compile(source).unwrap();
        let urgent = model.kind_of(ElementId::Vertex(VertexId(0)));
        let task = model.kinds[model.kind_names["task"].0].def.clone();
        assert_eq!(urgent.name(), "urgent");
        assert!(urgent.derives(task.clone()) && urgent.derives(kinds::Vertex) && !task.derives(urgent.clone()));
        assert_eq!(
            entries(&urgent.description().properties),
            [("priority", FieldType::Number, false)]
        );
        assert_eq!(entries(&urgent.description().fields), [("title", FieldType::String, false)]);
        assert!(!urgent.description().open);
        let hands = model.kind_of(ElementId::Edge(EdgeId(0)));
        assert!(hands.derives(kinds::Control) && hands.control().is_some());
        assert_eq!(hands.description().direction, Some(Directions::Directed));
        // a built-in kind reads as itself
        assert_eq!(model.kind_of(ElementId::Vertex(VertexId(1))), kinds::Vars.into());
    }

    #[test]
    fn a_kind_starts_as_its_base() {
        let base: KindDef = kinds::Control.into();
        let derived: KindDef = crate::ext::edge("escalates")
            .extends(kinds::Control)
            .property("severity", FieldType::Number)
            .required()
            .property("guard", FieldType::Any)
            .build()
            .into();
        assert!(derived.derives(kinds::Control) && derived.derives(kinds::Edge));
        assert!(!derived.derives(kinds::Data) && !base.derives(derived.clone()));
        assert!(derived.control().is_some());
        assert_eq!(derived.description().direction, Some(Directions::Directed));
        // a redeclared property replaces the inherited one where it stood
        assert_eq!(
            entries(&derived.description().properties),
            [
                ("rank", FieldType::Number, false),
                ("event", FieldType::String, false),
                ("after", FieldType::Number, false),
                ("guard", FieldType::Any, false),
                ("weight", FieldType::Number, false),
                ("max_traversals", FieldType::Number, false),
                ("reset", FieldType::Array, false),
                ("severity", FieldType::Number, true),
            ]
        );
    }
}
