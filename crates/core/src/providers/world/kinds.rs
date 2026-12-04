//! The kinds the world provider contributes.
use bts_lang::{FieldType as T, KindDef, Value, VertexKind, ext, kinds};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Build {
    Steps,
    Series,
    Members,
}

impl Build {
    // A world step accepts the plain progression edge.
    pub(super) fn accepts_step(edge: &bts_lang::Edge) -> bool {
        edge.def == KindDef::from(kinds::Control)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verb {
    Property,
    Defaults,
}

static STATEMENT: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("statement")
        .extends(kinds::Vars)
        .describes(Verb::Property)
        .closed()
        .property("subject", T::String)
        .required()
        .property("person", T::String)
        .default("third")
        .property("number", T::String)
        .default("singular")
        .property("verb", T::Any)
        .required()
        .property("complement", T::Any)
        .default(Value::Null)
        .property("modal", T::Any)
        .default(Value::Null)
        .property("tense", T::String)
        .default("present")
        .property("aspect", T::String)
        .default("simple")
        .property("polarity", T::String)
        .default("positive")
        .property("form", T::String)
        .default("statement")
        .property("asks", T::Any)
        .default(Value::Null)
        .field("clause", T::Object)
        .value(
            "{clause: {
        subject: {text: self.props.subject, person: self.props.person, number: self.props.number},
        predicate: {verb: self.props.verb, complement: self.props.complement},
        modal: self.props.modal,
        tense: self.props.tense,
        aspect: self.props.aspect,
        polarity: self.props.polarity,
        form: self.props.form,
        asks: self.props.asks,
    }}",
        )
        .field("text", T::String)
        .value("realize(self.clause)")
        .field("gives", T::String)
        .value("self.text")
        .build()
});

static POLICY: LazyLock<VertexKind> = LazyLock::new(|| ext::vertex("policy").extends(STATEMENT.clone()).closed().build());

pub(super) const SPEAKER: bts_lang::semantics::Source = bts_lang::semantics::Source {
    name: "world.bt",
    text: r#"+(speaker:schema{style: {type: "string", default: "conversational"}})
    -|:on|->(vertex)
    -|:provides{speaker: {type: "object", value: {wording: {style: self.props.style}}}}|->(context);"#,
};

static INTENT: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("intent")
        .extends(kinds::Vars)
        .closed()
        .property("name", T::String)
        .required()
        .field("constructions", T::Array)
        .required()
        .field("families", T::Array)
        .required()
        .field("text", T::String)
        .value(
            "express(
        {intent: self.props.name, constructions: self.constructions, families: self.families},
        {speaker: context.speaker})",
        )
        .requires("speaker", T::Object)
        .build()
});

static WALK: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("walk")
        .extends(kinds::Node)
        .describes(Build::Steps)
        .closed()
        .property("per", T::Any)
        .default(Value::Null)
        .requires("steps", T::Array)
        .requires("trace_index", T::Number)
        .requires("draws", T::Array)
        .requires("related", T::Object)
        .build()
});

static GIVEN: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("given")
        .extends(kinds::Node)
        .closed()
        .property("value", T::Any)
        .required()
        .field("gives", T::Any)
        .value("self.props.value")
        .build()
});

static EITHER: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("either")
        .extends(kinds::Node)
        .closed()
        .field("gives", T::Any)
        .value("null")
        .build()
});

static FACT: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("fact")
        .extends(WALK.clone())
        .closed()
        .field("value", T::Any)
        .value("context.steps[0]")
        .field("gives", T::Any)
        .value("self.value")
        .build()
});

static ENTITY: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("entity")
        .extends(WALK.clone())
        .closed()
        .field("attributes", T::Object)
        .value("merge({}, context.steps)")
        .field("related", T::Object)
        .value("context.related")
        .field("gives", T::Object)
        .value("self.attributes")
        .build()
});

static SETTING: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("setting")
        .extends(kinds::Subgraph)
        .describes(Build::Members)
        .closed()
        .field("members", T::Object)
        .value("context.members")
        .requires("members", T::Object)
        .build()
});

static PERSONA: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("persona")
        .extends(WALK.clone())
        .closed()
        .field("said", T::Array)
        .value("context.steps")
        .field("gives", T::Array)
        .value("self.said")
        .has("speaker")
        .build()
});

static SERIES: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("series")
        .extends(kinds::Node)
        .describes(Build::Series)
        .closed()
        .property("turns", T::Number)
        .default(1)
        .property("up_to", T::Any)
        .default(Value::Null)
        .property("weights", T::Any)
        .default(Value::Null)
        .field("place", T::Object)
        .value("context.place")
        .field("number", T::Number)
        .value("self.place.number")
        .field("turn", T::Number)
        .value("self.place.turn")
        .field("length", T::Number)
        .value("self.place.length")
        .field("first", T::Boolean)
        .value("self.turn == 0")
        .field("last", T::Boolean)
        .value("self.turn == self.length - 1")
        .field("id", T::String)
        .value("context.identity")
        .requires("trace_index", T::Number)
        .requires("place", T::Object)
        .requires("identity", T::String)
        .build()
});

static PART: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("part")
        .extends(kinds::Node)
        .describes(Verb::Property)
        .closed()
        .property("subject", T::Any)
        .default(Value::Null)
        .property("person", T::Any)
        .default(Value::Null)
        .property("number", T::Any)
        .default(Value::Null)
        .property("verb", T::Any)
        .default(Value::Null)
        .property("complement", T::Any)
        .default(Value::Null)
        .property("modal", T::Any)
        .default(Value::Null)
        .property("tense", T::Any)
        .default(Value::Null)
        .property("form", T::Any)
        .default(Value::Null)
        .property("aspect", T::Any)
        .default(Value::Null)
        .property("polarity", T::Any)
        .default(Value::Null)
        .property("asks", T::Any)
        .default(Value::Null)
        .field("gives", T::Object)
        .value(
            "{
        aspect: self.props.aspect,
        polarity: self.props.polarity,
        asks: self.props.asks,
        subject: self.props.subject,
        person: self.props.person,
        number: self.props.number,
        verb: self.props.verb,
        complement: self.props.complement,
        modal: self.props.modal,
        tense: self.props.tense,
        form: self.props.form,
    }",
        )
        .build()
});

static SENTENCE: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("sentence")
        .extends(WALK.clone())
        .describes(Verb::Defaults)
        .closed()
        .field("defaults", T::Object)
        .value(
            r#"{
        subject: null, person: "third", number: "singular", verb: null,
        complement: null, modal: null, tense: "present", form: "statement",
        aspect: "simple", polarity: "positive", asks: null, condition: null,
    }"#,
        )
        .field("grammar", T::Object)
        .value("merge(self.defaults, context.steps)")
        .field("clause", T::Object)
        .value(
            "{clause: {
        subject: {text: self.grammar.subject, person: self.grammar.person, number: self.grammar.number},
        predicate: {verb: self.grammar.verb, complement: self.grammar.complement},
        modal: self.grammar.modal,
        tense: self.grammar.tense,
        form: self.grammar.form,
        aspect: self.grammar.aspect,
        polarity: self.grammar.polarity,
        asks: self.grammar.asks,
    }, condition: self.grammar.condition}",
        )
        .field("plain", T::String)
        .value("realize(self.clause)")
        .field("text", T::String)
        .value("context.speaker == null ? self.plain : vary(self.clause, context.speaker.wording, context.draws)")
        .field("gives", T::String)
        .value("self.text")
        .requires("speaker", T::Any)
        .build()
});

static CONDITION: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("condition")
        .extends(kinds::Node)
        .describes(Verb::Property)
        .closed()
        .property("subject", T::String)
        .required()
        .property("person", T::String)
        .default("third")
        .property("number", T::String)
        .default("singular")
        .property("verb", T::Any)
        .required()
        .property("complement", T::Any)
        .default(Value::Null)
        .property("tense", T::String)
        .default("present")
        .property("aspect", T::String)
        .default("simple")
        .property("polarity", T::String)
        .default("positive")
        .field("gives", T::Object)
        .value(
            "{condition: {
        subject: {text: self.props.subject, person: self.props.person, number: self.props.number},
        predicate: {verb: self.props.verb, complement: self.props.complement},
        tense: self.props.tense,
        aspect: self.props.aspect,
        polarity: self.props.polarity,
    }}",
        )
        .build()
});

static COMPOUND: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("compound")
        .extends(WALK.clone())
        .describes(Takes::Clauses)
        .closed()
        .property("relation", T::String)
        .default("and")
        .field("text", T::String)
        .value("combine(context.steps, self.props.relation)")
        .field("gives", T::String)
        .value("self.text")
        .build()
});

static LIST: LazyLock<VertexKind> = LazyLock::new(|| {
    ext::vertex("list")
        .extends(WALK.clone())
        .closed()
        .field("items", T::Array)
        .value("context.steps")
        .field("text", T::String)
        .value("paragraph(context.steps)")
        .field("gives", T::String)
        .value("self.text")
        .build()
});

pub(super) const KINDS: &[fn() -> KindDef] = &[
    || STATEMENT.clone().into(),
    || POLICY.clone().into(),
    || INTENT.clone().into(),
    || WALK.clone().into(),
    || GIVEN.clone().into(),
    || EITHER.clone().into(),
    || FACT.clone().into(),
    || ENTITY.clone().into(),
    || SETTING.clone().into(),
    || PERSONA.clone().into(),
    || SERIES.clone().into(),
    || PART.clone().into(),
    || SENTENCE.clone().into(),
    || LIST.clone().into(),
    || CONDITION.clone().into(),
    || COMPOUND.clone().into(),
];
