//! Machine-readable graph language rules and expression contracts.
use serde::Serialize;

/// The language reference used by documentation and validation tools.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct Spec {
    /// Serialized reference format version.
    pub schema_version: u32,
    /// Language syntax version.
    pub language_version: u32,
    /// Language name.
    pub name: &'static str,
    /// Language purpose.
    pub summary: &'static str,
    /// Source grammar and layout.
    pub surface: SurfaceDesc,
    /// Expression forms.
    pub expressions: &'static [ExprDesc],
    /// Built-in function contracts.
    pub functions: &'static [FuncDesc],
    /// Built-in kind contracts.
    pub kinds: &'static [KindDesc],
    /// Language-wide validation rules.
    pub rules: &'static [RuleDesc],
    /// Compilation examples and expected outcomes.
    pub examples: &'static [Example],
}
impl Spec {
    /// Looks up a built-in kind within its graph construct.
    pub fn kind(&self, construct: &str, name: &str) -> Option<&KindDesc> {
        self.kinds
            .iter()
            .find(|kind| kind.construct == construct && kind.name == name)
    }
    /// Looks up a built-in function.
    pub fn function(&self, name: &str) -> Option<&FuncDesc> {
        self.functions.iter().find(|f| f.name == name)
    }
    /// Looks up a language rule by its stable identifier.
    pub fn rule(&self, id: Id) -> Option<&RuleDesc> {
        self.rules
            .iter()
            .chain(self.expressions.iter().flat_map(|e| e.rules))
            .chain(self.functions.iter().flat_map(|f| f.rules))
            .find(|r| r.id == id)
    }
}
/// A default behavior associated with a graph construct.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct KindDesc {
    /// Kind name.
    pub name: &'static str,
    /// Graph construct that recognizes the kind.
    pub construct: &'static str,
    /// Structural and behavioral contract.
    pub summary: &'static str,
    /// Context keys the kind supplies to what it leads to.
    pub provides: &'static [ContextDesc],
    /// Context keys the kind reads in its own properties.
    pub requires: &'static [ContextDesc],
}
/// A context key declared by a built-in kind.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct ContextDesc {
    /// Key read as context.name.
    pub name: &'static str,
    /// Value type, one of the schema descriptor types.
    #[serde(rename = "type")]
    pub ty: &'static str,
}
/// A stable textual identifier for an entry in the language reference.
#[derive(Debug, Clone, Copy, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Id(&'static str);

impl Id {
    /// Wraps a static identifier string without checking whether it exists in the reference.
    pub const fn new(value: &'static str) -> Self {
        Self(value)
    }

    /// Returns the underlying identifier string.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// The notation, grammar, and general notes for source text.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct SurfaceDesc {
    /// The notation used by the grammar.
    pub notation: &'static str,
    /// The source grammar as text.
    pub grammar: &'static str,
    /// Graph concepts in authoring order.
    pub concepts: &'static [Concept],
    /// Additional guidance for readers.
    pub notes: &'static [&'static str],
}

/// A graph concept and its concrete representation in source and results.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct Concept {
    /// Familiar graph or query term.
    pub name: &'static str,
    /// A source fragment in its enclosing context.
    pub spelling: &'static str,
    /// Identity or value produced.
    pub result: &'static str,
    /// Conditions on the fragment's use.
    pub constraint: &'static str,
}

/// Documentation for one supported expression form.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct ExprDesc {
    /// Reference labels such as feature availability tags.
    pub tags: &'static [&'static str],
    /// The stable reference identifier.
    pub id: Id,
    /// The documented source form.
    pub syntax: &'static str,
    /// A short explanation for readers.
    pub summary: &'static str,
    /// Examples demonstrating this entry.
    pub examples: &'static [&'static str],
    /// Rules associated with this entry.
    pub rules: &'static [RuleDesc],
}

/// Documentation for a language function and its constraints.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct FuncDesc {
    /// Reference labels such as feature availability tags.
    pub tags: &'static [&'static str],
    /// The stable reference identifier.
    pub id: Id,
    /// The name written in source.
    pub name: &'static str,
    /// The documented source form.
    pub syntax: &'static str,
    /// A short explanation for readers.
    pub summary: &'static str,
    /// Examples demonstrating this entry.
    pub examples: &'static [&'static str],
    /// Rules associated with this entry.
    pub rules: &'static [RuleDesc],
}

/// A validation rule in the language reference.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct RuleDesc {
    /// Reference labels such as feature availability tags.
    pub tags: &'static [&'static str],
    /// The stable reference identifier.
    pub id: Id,
    /// A short explanation for readers.
    pub summary: &'static str,
}

/// An example source module and its expected validity.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
pub struct Example {
    /// Reference labels such as feature availability tags.
    pub tags: &'static [&'static str],
    /// The stable reference identifier.
    pub id: Id,
    /// A short explanation for readers.
    pub summary: &'static str,
    /// Additional guidance about the example.
    pub note: &'static str,
    /// The complete source text for the example.
    pub source: &'static str,
    /// Whether compilation is expected to accept this example.
    pub valid: bool,
}

/// Stable identifiers for expression and function contracts.
pub mod ids {
    use super::Id;
    /// Stable language rule or function identifier.
    pub const FUNC_COUNT: Id = Id::new("func.count");
    /// Stable language rule or function identifier.
    pub const FUNC_COLLECT: Id = Id::new("func.collect");
    /// Stable language rule or function identifier.
    pub const FUNC_CHOICE: Id = Id::new("func.choice");
    /// Stable language rule or function identifier.
    pub const FUNC_RANGE: Id = Id::new("func.range");
    /// Stable language rule or function identifier.
    pub const FUNC_WEIGHTED: Id = Id::new("func.weighted");
    /// Stable language rule or function identifier.
    pub const FUNC_NORMAL: Id = Id::new("func.normal");
    /// Stable language rule or function identifier.
    pub const FUNC_LOGNORMAL: Id = Id::new("func.lognormal");
    /// Stable language rule or function identifier.
    pub const FUNC_EXPONENTIAL: Id = Id::new("func.exponential");
    /// Stable language rule or function identifier.
    pub const FUNC_PARETO: Id = Id::new("func.pareto");
    /// Stable language rule or function identifier.
    pub const FUNC_BETA: Id = Id::new("func.beta");
    /// Stable language rule or function identifier.
    pub const FUNC_POISSON: Id = Id::new("func.poisson");
    /// Stable language rule or function identifier.
    pub const FUNC_CHANCE: Id = Id::new("func.chance");
    /// Stable language rule or function identifier.
    pub const FUNC_UPPER: Id = Id::new("func.upper");
    /// Stable language rule or function identifier.
    pub const FUNC_LOWER: Id = Id::new("func.lower");
    /// Stable language rule or function identifier.
    pub const FUNC_TRIM: Id = Id::new("func.trim");
    /// Stable language rule or function identifier.
    pub const FUNC_REPLACE: Id = Id::new("func.replace");
    /// Stable language rule or function identifier.
    pub const FUNC_SPLIT: Id = Id::new("func.split");
    /// Stable language rule or function identifier.
    pub const FUNC_RENDER: Id = Id::new("func.render");
    /// Stable language rule or function identifier.
    pub const FUNC_COMPOSE: Id = Id::new("func.compose");
    /// Stable language rule or function identifier.
    pub const FUNC_SAMPLE: Id = Id::new("func.sample");
    /// Stable language rule or function identifier.
    pub const FUNC_JOIN: Id = Id::new("func.join");
    /// Stable language rule or function identifier.
    pub const FUNC_CONTAINS: Id = Id::new("func.contains");
    /// Stable language rule or function identifier.
    pub const FUNC_STARTS_WITH: Id = Id::new("func.starts_with");
    /// Stable language rule or function identifier.
    pub const FUNC_ENDS_WITH: Id = Id::new("func.ends_with");
    /// Stable language rule or function identifier.
    pub const FUNC_LEN: Id = Id::new("func.len");
    /// Stable language rule or function identifier.
    pub const FUNC_FORMAT: Id = Id::new("func.format");
    /// Stable language rule or function identifier.
    pub const FUNC_CLAMP: Id = Id::new("func.clamp");
    /// Stable language rule or function identifier.
    pub const FUNC_ROUND: Id = Id::new("func.round");
    /// Stable language rule or function identifier.
    pub const FUNC_FLOOR: Id = Id::new("func.floor");
    /// Stable language rule or function identifier.
    pub const FUNC_CEIL: Id = Id::new("func.ceil");
    /// Stable language rule or function identifier.
    pub const FUNC_ABS: Id = Id::new("func.abs");
    /// Stable language rule or function identifier.
    pub const FUNC_MIN: Id = Id::new("func.min");
    /// Stable language rule or function identifier.
    pub const FUNC_MAX: Id = Id::new("func.max");
    /// Stable language rule or function identifier.
    pub const FUNC_UUID: Id = Id::new("func.uuid");
    /// Stable language rule or function identifier.
    pub const FUNC_HEX: Id = Id::new("func.hex");
    /// Stable language rule or function identifier.
    pub const FUNC_ALPHANUM: Id = Id::new("func.alphanum");
    /// Stable language rule or function identifier.
    pub const SCALAR_INTERPOLATION: Id = Id::new("rule.scalar-interpolation");
    /// Stable language rule or function identifier.
    pub const UNIQUE_OBJECT_KEYS: Id = Id::new("rule.unique-object-keys");
    /// Stable language rule or function identifier.
    pub const FINITE_NUMBERS: Id = Id::new("rule.finite-numbers");
    /// Stable language rule or function identifier.
    pub const KNOWN_FUNCTIONS: Id = Id::new("rule.known-functions");
    /// Stable language rule or function identifier.
    pub const CHOICE_ALTERNATIVES: Id = Id::new("rule.choice-alternatives");
    /// Stable language rule or function identifier.
    pub const RANGE_BOUNDS: Id = Id::new("rule.range-bounds");
    /// Stable language rule or function identifier.
    pub const FUNC_ARITY: Id = Id::new("rule.function-arity");
    /// Stable language rule or function identifier.
    pub const FUNC_ARG_TYPES: Id = Id::new("rule.function-argument-types");
    /// Stable language rule or function identifier.
    pub const WEIGHTED_OPTIONS: Id = Id::new("rule.weighted-options");
    /// Stable language rule or function identifier.
    pub const DIST_PARAMS: Id = Id::new("rule.distribution-params");
    /// Stable language rule or function identifier.
    pub const FORMAT_TEMPLATE: Id = Id::new("rule.format-template");
    /// Stable language rule or function identifier.
    pub const SPLIT_SEPARATOR: Id = Id::new("rule.split-separator");
    /// Stable language rule or function identifier.
    pub const JOIN_ELEMENTS: Id = Id::new("rule.join-elements");
    /// Stable language rule or function identifier.
    pub const CLAMP_BOUNDS: Id = Id::new("rule.clamp-bounds");
    /// Stable language rule or function identifier.
    pub const INTEGER_RESULTS: Id = Id::new("rule.integer-results");
    /// Stable language rule or function identifier.
    pub const RANDOM_LENGTH: Id = Id::new("rule.random-string-length");
    /// Stable language rule or function identifier.
    pub const PROVIDER_FUNCTIONS: Id = Id::new("rule.provider-functions");
    /// Stable language rule or function identifier.
    pub const OPERAND_TYPES: Id = Id::new("rule.operand-types");
    /// Stable language rule or function identifier.
    pub const INDEXABLE_TARGETS: Id = Id::new("rule.indexable-targets");
    /// Stable language rule or function identifier.
    pub const INDEX_BOUNDS: Id = Id::new("rule.index-bounds");
    /// Stable language rule or function identifier.
    pub const SLICEABLE_TARGETS: Id = Id::new("rule.sliceable-targets");
    /// Stable language rule or function identifier.
    pub const SLICE_BOUNDS: Id = Id::new("rule.slice-bounds");
    /// Stable language rule or function identifier.
    pub const SPREAD_OPERANDS: Id = Id::new("rule.spread-operands");
    /// Stable language rule or function identifier.
    pub const FOR_COLLECTIONS: Id = Id::new("rule.for-collections");
    /// Stable language rule or function identifier.
    pub const STATIC_FOR: Id = Id::new("rule.static-for");
    /// Stable language rule or function identifier.
    pub const BOOLEAN_CONDITIONS: Id = Id::new("rule.boolean-conditions");
    /// Stable language rule or function identifier.
    pub const NONZERO_DIVISORS: Id = Id::new("rule.nonzero-divisors");
    /// Stable language rule or function identifier.
    pub const INTEGER_ARITHMETIC: Id = Id::new("rule.integer-arithmetic");
    /// Stable language rule or function identifier.
    pub const STATIC_STRUCTURE: Id = Id::new("rule.static-structure");
}
const FINITE_NUMBERS_RULE: RuleDesc = RuleDesc {
    tags: &[],
    id: ids::FINITE_NUMBERS,
    summary: "Every number must be representable as a finite integer or floating-point value.",
};

const CHOICE_RULES: &[RuleDesc] = &[RuleDesc {
    tags: &[],
    id: ids::CHOICE_ALTERNATIVES,
    summary: "`choice` takes at least one alternative.",
}];

const RANGE_RULES: &[RuleDesc] = &[RuleDesc {
    tags: &[],
    id: ids::RANGE_BOUNDS,
    summary: "`range` takes exactly two finite numbers with min <= max.",
}];

/// The arity rule every function follows, for providers that document a function.
pub const FUNC_ARITY_RULE: RuleDesc = RuleDesc {
    tags: &[],
    id: ids::FUNC_ARITY,
    summary: "A function takes the arguments its syntax documents; `choice`, `weighted`, `min`, `max`, and `format` accept a variable number. `compose` accepts an optional separator.",
};

/// The argument type rule every function follows, for providers that document a function.
pub const FUNC_ARG_TYPES_RULE: RuleDesc = RuleDesc {
    tags: &[],
    id: ids::FUNC_ARG_TYPES,
    summary: "A function argument must have the documented type, known before evaluation; an argument whose type is only known during evaluation (e.g. a `choice` with mixed alternatives) is rejected.",
};

const DIST_PARAMS_RULE: RuleDesc = RuleDesc {
    tags: &[],
    id: ids::DIST_PARAMS,
    summary: "Distribution parameters are constant finite numbers: `normal` takes stddev >= 0, `lognormal` takes median > 0 and sigma >= 0, `exponential` and `poisson` take mean > 0, `pareto` takes min > 0 and shape > 0, `beta` takes alpha > 0 and beta > 0, and `chance` takes a probability between 0 and 1.",
};

const SAMPLING_RULES: &[RuleDesc] = &[FUNC_ARITY_RULE, DIST_PARAMS_RULE, FINITE_NUMBERS_RULE];

const WEIGHTED_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    RuleDesc {
        tags: &[],
        id: ids::WEIGHTED_OPTIONS,
        summary: "`weighted` takes at least one `[value, weight]` pair; weights are constant non-negative finite numbers, at least one of them positive.",
    },
];

const TEXT_FUNC_RULES: &[RuleDesc] = &[FUNC_ARITY_RULE, FUNC_ARG_TYPES_RULE];

const SPLIT_FUNC_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    FUNC_ARG_TYPES_RULE,
    RuleDesc {
        tags: &[],
        id: ids::SPLIT_SEPARATOR,
        summary: "`split` requires a non-empty separator; a constant empty separator is rejected during validation, and a dynamic one fails the run during evaluation.",
    },
];

const JOIN_FUNC_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    FUNC_ARG_TYPES_RULE,
    RuleDesc {
        tags: &[],
        id: ids::JOIN_ELEMENTS,
        summary: "`join` stringifies string, number, and boolean elements; any other element fails the run during evaluation.",
    },
];

const FORMAT_FUNC_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    FUNC_ARG_TYPES_RULE,
    RuleDesc {
        tags: &[],
        id: ids::FORMAT_TEMPLATE,
        summary: "`format` takes a constant string template with exactly one `{}` placeholder per remaining argument, replaced in order. `{{` and `}}` are a literal `{` and `}`.",
    },
];

const NUMERIC_FUNC_RULES: &[RuleDesc] = &[FUNC_ARITY_RULE, FUNC_ARG_TYPES_RULE, FINITE_NUMBERS_RULE];

const CLAMP_FUNC_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    FUNC_ARG_TYPES_RULE,
    RuleDesc {
        tags: &[],
        id: ids::CLAMP_BOUNDS,
        summary: "`clamp` bounds must satisfy min <= max; a constant violation is rejected during validation, and a dynamic one fails the run during evaluation.",
    },
];

const ROUNDING_FUNC_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    FUNC_ARG_TYPES_RULE,
    RuleDesc {
        tags: &[],
        id: ids::INTEGER_RESULTS,
        summary: "`round`, `floor`, and `ceil` produce integers; a result outside the 64-bit integer range fails the run during evaluation.",
    },
];

const RANDOM_STRING_RULES: &[RuleDesc] = &[
    FUNC_ARITY_RULE,
    RuleDesc {
        tags: &[],
        id: ids::RANDOM_LENGTH,
        summary: "`hex` and `alphanum` take a constant non-negative integer length.",
    },
];

const UUID_RULES: &[RuleDesc] = &[FUNC_ARITY_RULE];

const FUNCS: &[FuncDesc] = &[
    FuncDesc {
        tags: &["query"],
        id: ids::FUNC_COUNT,
        name: "count",
        syntax: "count()",
        summary: "Counts the matching records in the current query group. With no group key an empty input yields one zero.",
        examples: &["/:all {select: count()} |road:link|/"],
        rules: &[],
    },
    FuncDesc {
        tags: &["query"],
        id: ids::FUNC_COLLECT,
        name: "collect",
        syntax: "collect(expression)",
        summary: "Evaluates the expression for each group member and collects the values in match order, preserving graph identities. With no group key an empty input yields one empty array.",
        examples: &["/:all {select: collect(road)} |road:link|/"],
        rules: &[],
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_CHOICE,
        name: "choice",
        syntax: "choice(value, ...)",
        summary: "Picks one of its alternatives uniformly at random on evaluation. Alternatives may be any value, including nested functions.",
        examples: &["choice(\"gpt-4o\", \"gpt-4o-mini\")", "choice(1, 2, range(5, 9))"],
        rules: CHOICE_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_RANGE,
        name: "range",
        syntax: "range(min, max)",
        summary: "Samples a number uniformly between min and max (inclusive) on evaluation. Two integer bounds sample an integer; otherwise a float.",
        examples: &["range(80, 400)", "range(0.0, 1.0)"],
        rules: RANGE_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_WEIGHTED,
        name: "weighted",
        syntax: "weighted([value, weight], ...)",
        summary: "Picks one of its `[value, weight]` pairs at random on evaluation, with probability proportional to its weight. Values may be any value, including nested functions; weights are constant non-negative numbers that need not sum to 1.",
        examples: &[
            "weighted([\"gpt-4o\", 8], [\"gpt-4o-mini\", 2])",
            "weighted([range(1, 3), 0.9], [10, 0.1])",
        ],
        rules: WEIGHTED_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_NORMAL,
        name: "normal",
        syntax: "normal(mean, stddev)",
        summary: "Samples a float from a normal (Gaussian) distribution with the given mean and standard deviation on evaluation.",
        examples: &["normal(0.7, 0.1)", "clamp(normal(100, 15), 0, 200)"],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_LOGNORMAL,
        name: "lognormal",
        syntax: "lognormal(median, sigma)",
        summary: "Samples a positive float from a log-normal distribution on evaluation, parameterized by its median and the sigma of the underlying normal; `lognormal(300, 0.5)` centers near 300 with a long right tail.",
        examples: &["lognormal(300, 0.5)", "clamp(lognormal(120, 0.8), 10, 30000)"],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_EXPONENTIAL,
        name: "exponential",
        syntax: "exponential(mean)",
        summary: "Samples a positive float from an exponential distribution with the given mean on evaluation.",
        examples: &["exponential(250)", "round(exponential(30))"],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_PARETO,
        name: "pareto",
        syntax: "pareto(min, shape)",
        summary: "Samples a heavy-tailed float at least min from a Pareto distribution on evaluation; smaller shapes produce heavier tails.",
        examples: &["pareto(100, 1.5)", "round(pareto(50, 2))"],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_BETA,
        name: "beta",
        syntax: "beta(alpha, beta)",
        summary: "Samples a float between 0 and 1 from a beta distribution with the given shape parameters on evaluation.",
        examples: &["beta(2, 5)", "round(beta(8, 2) * 100)"],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_POISSON,
        name: "poisson",
        syntax: "poisson(mean)",
        summary: "Samples a non-negative integer count from a Poisson distribution with the given mean on evaluation.",
        examples: &["poisson(3)", "poisson(0.4)"],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_CHANCE,
        name: "chance",
        syntax: "chance(probability)",
        summary: "Produces true with the given probability on evaluation, false otherwise.",
        examples: &["chance(0.1)", "chance(0.9) ? \"hit\" : \"miss\""],
        rules: SAMPLING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_UPPER,
        name: "upper",
        syntax: "upper(text)",
        summary: "Uppercases a string on evaluation.",
        examples: &["upper(\"info\")", "upper(choice(\"get\", \"post\"))"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_LOWER,
        name: "lower",
        syntax: "lower(text)",
        summary: "Lowercases a string on evaluation.",
        examples: &["lower(settings.model)", "lower(\"WARN\")"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_TRIM,
        name: "trim",
        syntax: "trim(text)",
        summary: "Removes leading and trailing whitespace from a string on evaluation.",
        examples: &["trim(\"  padded  \")"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_REPLACE,
        name: "replace",
        syntax: "replace(text, from, to)",
        summary: "Replaces every occurrence of from with to in a string on evaluation; an empty from leaves the string unchanged.",
        examples: &["replace(settings.model, \"gpt-\", \"\")", "replace(\"a b c\", \" \", \"-\")"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_SPLIT,
        name: "split",
        syntax: "split(text, separator)",
        summary: "Splits a string around each occurrence of the non-empty separator on evaluation, producing an array of strings.",
        examples: &["split(\"a,b,c\", \",\")", "split(settings.path, \"/\")[0]"],
        rules: SPLIT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_RENDER,
        name: "render",
        syntax: "render(template, values)",
        summary: "Substitutes {name} placeholders with string, number, or boolean values from an object. Double braces escape literal braces. Missing names, non-scalar replacements, empty names, and unmatched braces fail during evaluation. Extra values are allowed and replacements are not recursively rendered. Numeric rendering preserves authored float types, including a trailing .0 for whole floats and the sign of negative zero. Nonzero floats use scientific notation below 0.00001 in magnitude or at and above 1e16, with no leading zeros in the exponent.",
        examples: &[r#"render("Hello {name}!", { name: "Sam" })"#],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_COMPOSE,
        name: "compose",
        syntax: "compose(parts[, separator])",
        summary: "Joins string parts, skipping null and empty strings. The separator defaults to a space. Whitespace and punctuation are preserved. Other element types fail during evaluation.",
        examples: &[r#"compose(["Hi!", null, "How can I help?"])"#],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_SAMPLE,
        name: "sample",
        syntax: "sample(array, count)",
        summary: "Selects array positions uniformly without replacement and returns their values in source order. Duplicate values remain distinct positions. Count must be an integer from zero through the array length, otherwise evaluation fails.",
        examples: &[r#"sample(["parking", "keys", "hours"], 2)"#],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_JOIN,
        name: "join",
        syntax: "join(array, separator)",
        summary: "Joins the elements of an array into one string with the separator between them on evaluation; string, number, and boolean elements are stringified.",
        examples: &["join(settings.tags, \", \")", "join([1, 2, 3], \"-\")"],
        rules: JOIN_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_CONTAINS,
        name: "contains",
        syntax: "contains(target, needle)",
        summary: "Checks for a substring in text, a scalar element in an array, or a string key in an object. A key with a null value still exists.",
        examples: &[
            "contains(settings.model, \"mini\")",
            "contains(settings.tags, \"prod\")",
            "contains({status: null}, \"status\")",
        ],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_STARTS_WITH,
        name: "starts_with",
        syntax: "starts_with(text, prefix)",
        summary: "True when a string starts with the given prefix, on evaluation.",
        examples: &["starts_with(settings.model, \"gpt\")"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_ENDS_WITH,
        name: "ends_with",
        syntax: "ends_with(text, suffix)",
        summary: "True when a string ends with the given suffix, on evaluation.",
        examples: &["ends_with(settings.model, \"-mini\")"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_LEN,
        name: "len",
        syntax: "len(value)",
        summary: "The number of characters in a string or elements in an array, as an integer, on evaluation.",
        examples: &["len(settings.models)", "len(\"hello\")"],
        rules: TEXT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_FORMAT,
        name: "format",
        syntax: "format(template, value, ...)",
        summary: "Replaces each `{}` placeholder in a constant string template with the corresponding argument, stringified, in order, on evaluation. Write `{{` and `}}` for a literal brace. Arguments and `${...}` interpolation may contain expressions, including functions.",
        examples: &[
            "format(\"model={} tokens={}\", settings.model, range(80, 400))",
            "format(\"{{\\\"limit\\\": {}}}\", settings.limit)",
        ],
        rules: FORMAT_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_CLAMP,
        name: "clamp",
        syntax: "clamp(value, min, max)",
        summary: "Limits a number to the inclusive range [min, max] on evaluation. Three integers produce an integer; otherwise a float.",
        examples: &[
            "clamp(lognormal(300, 0.7), 20, 30000)",
            "clamp(settings.temperature, 0.0, 1.0)",
        ],
        rules: CLAMP_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_ROUND,
        name: "round",
        syntax: "round(value)",
        summary: "Rounds a number to the nearest integer on evaluation; integers pass through unchanged.",
        examples: &["round(lognormal(120, 0.5))", "round(settings.score * 100)"],
        rules: ROUNDING_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_FLOOR,
        name: "floor",
        syntax: "floor(value)",
        summary: "Rounds a number down to the nearest integer on evaluation; integers pass through unchanged.",
        examples: &["floor(exponential(4))"],
        rules: ROUNDING_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_CEIL,
        name: "ceil",
        syntax: "ceil(value)",
        summary: "Rounds a number up to the nearest integer on evaluation; integers pass through unchanged.",
        examples: &["ceil(range(0.1, 4.9))"],
        rules: ROUNDING_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_ABS,
        name: "abs",
        syntax: "abs(value)",
        summary: "The absolute value of a number, on evaluation. An integer produces an integer, a float produces a float.",
        examples: &["abs(normal(0, 5))"],
        rules: NUMERIC_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_MIN,
        name: "min",
        syntax: "min(value, value, ...)",
        summary: "The smallest of two or more numbers, on evaluation. All integers produce an integer; otherwise a float.",
        examples: &["min(range(1, 10), 5)", "min(settings.limit, poisson(6), 100)"],
        rules: NUMERIC_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_MAX,
        name: "max",
        syntax: "max(value, value, ...)",
        summary: "The largest of two or more numbers, on evaluation. All integers produce an integer; otherwise a float.",
        examples: &["max(normal(50, 20), 0)"],
        rules: NUMERIC_FUNC_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_UUID,
        name: "uuid",
        syntax: "uuid()",
        summary: "A random version-4 UUID string on evaluation, drawn from the seeded generator so runs stay reproducible.",
        examples: &["uuid()"],
        rules: UUID_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_HEX,
        name: "hex",
        syntax: "hex(length)",
        summary: "A random lowercase hexadecimal string of the given constant length, on evaluation.",
        examples: &["hex(16)", "format(\"req_{}\", hex(8))"],
        rules: RANDOM_STRING_RULES,
    },
    FuncDesc {
        tags: &[],
        id: ids::FUNC_ALPHANUM,
        name: "alphanum",
        syntax: "alphanum(length)",
        summary: "A random alphanumeric string (0-9, A-Z, a-z) of the given constant length, on evaluation.",
        examples: &["alphanum(12)"],
        rules: RANDOM_STRING_RULES,
    },
];

const LANGUAGE_RULES: &[RuleDesc] = &[
    RuleDesc {
        tags: &[],
        id: Id::new("kind.declarations"),
        summary: "The + marker introduces a root definition, written as a graph statement. Its head is a vertex declaration whose name is the defined name and whose head kind is vertex, edge, split, join, transition, graph, subgraph or schema. A schema applies to vertex with -|:on|->(vertex). Edges from the head relate it to other definitions: extends names its base, has attaches a schema, on lists the constructs a schema applies to, and provides and requires declare context keys. Graph and subgraph heads derive from the corresponding built-in vertex kind. Other kinds without extends derive from their construct root. Bases resolve forward to declared kinds or construct roots and built-in kinds. Definition names, kind names and definition relationship targets are unquoted identifiers. Instance names also accept plain strings. Kinds and schemas are unique in one namespace separate from instance names, cannot shadow built-ins or reserved names, and cannot form inheritance cycles. A kind extends at most one base, and bases and instances must use the same construct category. A definition-only module is valid. Derived kinds retain the validation of their built-in base and operation identity.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("kind.schemas"),
        summary: "The braces that hug the kind in a definition header hold property descriptors and the spaced braces after them, its body, hold field descriptors, mirroring an instance's properties and content. Only vertex kinds, action kinds and schemas on vertex have a body. An action kind is an edge kind that extends action, and its body declares the fields of the action. One name cannot be declared as both a property and a field, on a kind or across what it inherits and attaches. On an edge kind the header key direction is reserved: it takes directed, undirected or either instead of a descriptor. Omitting direction inherits the base allowance. Extensions may narrow either but cannot widen or contradict an inherited allowance. On a vertex kind the header key open is reserved: it takes a literal boolean instead of a descriptor. A vertex kind is closed unless open is true, and a kind whose base is closed cannot set it. Each descriptor accepts type, required, default and role, and a field descriptor also accepts value. Types are any, string, number, boolean, array and object. Omitted type is any for a new field and inherited for an override. required is a literal boolean. Defaults are constant expressions without instance references or function evaluation. A value is an expression that computes the field for each instance that omits it. It is lowered once for each such instance as if that instance had written it, so self is the instance. It reads self and context only, and a graph name or a pattern in it is an error. It may sample and call functions. An object literal an instance writes over a value that is an object literal is merged with it, one level deep: the value's keys keep their order, a key the instance writes replaces the value's, and the instance's other keys follow. The keys left to the value stay the kind's expressions and the rest are the instance's. Any other written field, including <~ and an object with a spread, replaces the value whole. A descriptor takes a default or a value, not both, and a property descriptor takes no value. An error inside a value is reported at the instance, with the kind and the field named. A computed field affects nothing but itself. role does not install an operation. The input role preserves references to the field and its nested values as runtime reads, even when its authored fallback is constant. Consumers may supply a value at that boundary. Constant folding and branch proofs cannot assume the fallback is the supplied value. Output roles preserve field reference identity without installing evaluation behavior. Other roles remain descriptive metadata. Duplicate keys and unknown descriptors are errors. Nested object schemas and collection element schemas are not yet supported.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("kind.inheritance"),
        summary: "Kinds type a graph as a type graph types a typed graph: every element has a kind, and a kind extends its base. Extensions inherit properties, fields, requiredness, defaults, values, roles and schemas. They may add entries, narrow any to a specific type, require optional fields and override defaults and values. Stating a default replaces an inherited value, and stating a value replaces an inherited default. An object value stated over an inherited object value is merged over it by key, one level deep, the way an object an instance writes is merged over a computed object: the inherited keys keep their place, a stated key replaces the inherited one, and new keys follow. A stated value that is not an object literal, or an object with a spread, replaces the inherited value whole, and so does any value stated over one that is not an object literal. An instance writes over the merged object in the same way. They cannot change a concrete inherited type or make a required field optional. Effective defaults must satisfy the effective type, and a computed value must satisfy it for each instance. Declared properties are strict. Content fields are strict for a closed kind and free for an open one. Described content fields receive type and requiredness checks. Bindings retain declared types for subsequent references even when their values depend on runtime context. Consumers must validate runtime values against these types. Each reachable alternative of a conditional expression must satisfy its expected type, while genuinely unknown runtime values defer validation. Missing fields receive their value or default when available, otherwise required fields must be explicitly supplied. An authored <~ counts as a declared input, not a delivered value. Extensions inherit context keys. A declaration may narrow an inherited key from any to a specific type and cannot change a concrete type. One kind may both provide and require a key. The key history cannot be declared.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("kind.relationships"),
        summary: "A relationship is one unnamed directed edge from the definition header to a name: -|:extends|->(base), -|:has|->(schema) or -|:on|->(construct). extends, has and on take no properties. Targets are references resolved in the kind namespace, never declarations. One relationship may follow the head on its line. Two or more are aligned continuation lines, so each starts at the head. A relationship that continues from another relationship's target, an edge list, a split, a leftward edge or an undirected edge is an error. Kinds accept extends and has. Schemas accept extends and on. A vertex kind also accepts -|:emits|->(kind) and -|:accepts|->(kind), which name an action kind and take no properties. They state the actions an element of the kind emits and accepts as a component of a composition, and a kind inherits them from its base. provides and requires each take a brace list of context keys and target the reserved name context: -|:provides{key: {type: \"string\"}}|->(context). Each key takes a descriptor. A required key accepts type alone, any when omitted. A provided key accepts type and value, the expression its elements supply: -|:provides{key: {type: \"string\", value: self.props.name}}|->(context). Kinds and schemas on every construct accept both.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("kind.schema-attachments"),
        summary: "A schema declares property and field descriptors and context keys that kinds attach with has. It carries no behavior of a built-in kind and cannot be instantiated. A schema lists the constructs it applies to with on, and a kind may only have schemas that are on its construct. Only vertices have content fields, so a schema with fields is on vertex alone. A schema may extend one schema: it inherits that schema's entries under the kind inheritance rules and its on list, and may list on only to narrow it. A schema cannot use has. A kind's schemas are those of its base, those it attaches and every schema they extend, and attaching one it already has changes nothing. Schema entries are merged after the base and before the kind's own descriptors, which may restrict them like inherited entries. An entry or context key declared by two unrelated schemas, or by a schema and the kind's base, is an error at the has relationship. Models retain each kind's schemas.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.inputs"),
        summary: "A direct vertex field gives a value with ~|:data {expression}|~>, takes a field with <~|field|~, or relays it with <~|field|~>. Bare <~ takes the field of the same name. Every immediate control predecessor must give the requested name. Each occurrence takes from its arriving predecessor. After a combining join use a vertex reference such as <~|(order).id|~. A reference can also take from a giver beyond the immediate predecessor. A receiving field keeps its schema type and suppresses its default.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.wires"),
        summary: "Data follows a port graph: a field that gives or takes is a port of its vertex, and a data edge joins two ports. Each giving and receiving field pair connects through one directed data edge. A giving wire has an optional name, a required colon and kind, then optional properties that hug the kind. Its body is the payload, a spaced brace group that encloses a field list or one expression. Omitted and empty payloads give null. The payload {{}} gives an empty object. A relay header describes its incoming wire. A receiving port can list alternatives in inputs. Each entry has a from field and an optional wire reference to a written edge. A relay uses the selected input and gives its value onward. A single pair can reuse a written data edge with the same endpoints. When several pairs share the endpoints, name the written edge on its intended pair. Other pairs infer separate edges. Each bound wire carries the value of its giving field. A data edge whose source is itself an edge records structure and delivers no value. Value delivery requires a giving port and a receiving port. Known payload types must fit the receiving field.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.direction"),
        summary: "A graph is a multigraph: parallel edges and self-loops are allowed, and each keeps its own identity. Ordinary connectors are -|headers|-> for directed edges and -|headers|- for undirected edges. Each declaration creates a distinct identity, including parallel edges and self-loops. The root edge kind and link permit either direction. control, depends, contains and data require directed edges. incidence requires undirected edges. Direction is set in an edge kind's definition header, not an instance property. A named edge can be either endpoint. A reference selects that edge itself. In an inline series each group of parallel edges starts at the same source and targets the entire next group. The chain continues from the final endpoint. Control arriving at it traverses it to its target. An edge rejects incoming data. Endpoint definitions must be acyclic.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.subgraph"),
        summary: "A subgraph definition declares selection properties, fields and context. Each instance selects its own existing vertices and edges by reference. Write the members inside the parentheses after the header and the optional body, separated by commas. A trailing comma is allowed. In bts a subgraph is also a vertex so it can be an edge endpoint. Membership is explicit and unique. Every selected edge must have both endpoints in the vertex selection. Isolated vertices are allowed. A subgraph creates no containment, copies, occurrence or implicit membership for itself. Overlapping selections are allowed. Constraints apply only to selected relationships, so a containment DAG and cyclic behavior may coexist.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.subgraph-policy"),
        summary: "Graphs and subgraphs accept validate, partition, class, acyclic, connected, self_loops, max_parallel, indegree, outdegree and degree. validate is definition by default, materialized or both. Compilation always checks configuration and membership. Definition and both enforce structural constraints during compilation. Materialized and both require enforcement within each materialization group by a consumer, which must reject unsupported enforcement rather than silently skip it. Materialized membership expands selected definitions to their occurrences and edges within the same group.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.subgraph-structure"),
        summary: "acyclic is none by default, directed or underlying. directed requires all selected edges to be directed and prohibits directed cycles. underlying ignores direction but preserves distinct edge identities, so parallel edges and self-loops form cycles. connected is none by default, weak or strong. Weak ignores direction. Strong respects directed edges and traverses undirected edges either way. A singleton satisfies either connectivity requirement. An empty selection fails weak and strong connectivity.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.subgraph-counts"),
        summary: "self_loops defaults to true. False rejects selected self-loops, including back edges to their own source. max_parallel is an optional nonnegative integer bound. Directed edges count by ordered endpoint pair and undirected edges by unordered pair, in separate categories. Kinds do not divide these counts. indegree and outdegree contain optional nonnegative integer min and max bounds for every selected vertex, counting directed edges only. degree has the same shape and counts all incident ends. Parallel edges count separately. A directed loop contributes one to indegree and one to outdegree. Every loop contributes two to degree. Bounds are inclusive and min cannot exceed max. Omitted bounds are unrestricted.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.hyperedges"),
        summary: "Multi-party relationships follow a hypergraph, written as its incidence graph: a hyperedge is a vertex, and an incidence edge joins it to each vertex it is incident to. Hyperedges and incidence edges need no new construct. Each undirected incidence connects exactly one hyperedge or a vertex derived from hyperedge to one participant. The role property is member by default, input or output. Member-only relationships are undirected. Directed relationships require at least one input and output and cannot mix member roles. Roles express relationship direction without initiating execution. Hyperedge participants, inputs and outputs accept inclusive min and max incidence-count bounds. unique defaults to true and prohibits repeated participant identity within the same role, while allowing one participant to be both input and output. Separate hyperedges preserve distinct identities even with identical participants.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.exclusive-weights"),
        summary: "Weights give the random walk on a weighted graph: an edge is taken in proportion to its weight. An exclusive split with branch weights selects one eligible branch using relative weights and seeded randomness. Each edge in a branch requires an explicit finite nonnegative weight and the weights of parallel edges must agree. Evaluate all branch guards before evaluating its weights. Zero excludes a branch. If no positive-weight branch qualifies, no branch is selected and that path stops. Each occurrence samples again. count is not supported. Known invalid weights fail compilation and dynamic weights are checked by the consumer.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.each"),
        summary: "An each split takes an items array. The expression a..b yields the integers from a through b inclusive in ascending order. The interval is empty when b is less than a. Both endpoints must be integers. Arithmetic binds more tightly than the interval operator. Known non-array values are rejected and runtime values must be checked by consumers. Every array item creates a distinct occurrence of every branch target, retaining definition identity and ancestry. each provides item, index and count, the current item, its zero-based position and the collection length, to its branch targets. Every listed branch participates, so branch guards are prohibited. The occurrences an each creates take turns in time unless the split says otherwise. An optional concurrency property says how many run at a time. It is a positive integer, with runtime-dependent values checked by the consumer, or the string all, which starts them all at once. Empty arrays create no branch occurrences. Compilation preserves the array expression and graph definitions rather than instantiating occurrences.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.observation"),
        summary: "Built-in joins accept observe: arrival by default or result. Arrival observes data delivered along a listed edge. Result observes the emitted payload of the target occurrence reached through that edge, not every occurrence of its vertex definition. Consumers define payload production through authored values or registered operations. An undirected arrival records which endpoint it reached. Split context identifies the branch target. A standalone undirected arrival must carry its target explicitly.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.groups"),
        summary: "An execution has a default occurrence group. Instances create nested iteration groups and retain a shared batch identity for history. Attached joins observe the split batch in its enclosing group, so repeated branches can contribute multiple arrivals. Joins inside an iteration use that iteration group. Loop iterations preserve their enclosing group. A group closes explicitly after all contributing occurrences settle, including failures and cancellations. Outside a split a consumer must supply group identity and a closing event. Silence and elapsed time do not close groups implicitly. Independent groups are never combined implicitly. Definition identity, occurrence identity, ancestry, correlation and observation identity are distinct runtime responsibilities. A synchronize join repeatedly consumes one observation per listed input within its group in FIFO order. Unmatched arrivals or a missing listed input fail at closure. reduce consumes repeated observations, including multiple occurrences of the same listed edge.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.reduce"),
        summary: "reduce requires initial and combine. reduce requires accumulator and arrival for its combine property and provides accumulator and arrivals to its target. Each observation updates context.accumulator using combine, with the observed payload in context.arrival.value. Emit one result on explicit group closure. An empty group emits initial. order is source by default or arrival. Source order follows the stable logical occurrence order assigned by the producer, including each item index and branch position, independent of scheduling. Arrival order uses actual observation order and may vary with scheduling. Consumers must provide that ordering or reject the configuration. Compiler validation does not execute combination or group scheduling.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.failures"),
        summary: "Built-in join policies on_failure and on_cancel accept fail by default or skip. A failed required contributor prevents a successful group result under fail. Skip excludes the failed or cancelled contributor. Inactive unselected branches are not failures or cancellations. Skipped contributors cannot satisfy a partial join count, and an impossible partial join must fail when the group closes. A reduce with no surviving contributions emits initial. discriminator and partial may emit once their criteria are met and do not retroactively retract an emitted result due to unrelated later failures. Waiting joins must account for inactive inputs explicitly rather than wait for observations that cannot occur.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("kind.sources"),
        // provider schemas are opt-in data contracts, not installed runtime operations
        summary: "Callers may supply named definition sources before compilation through semantics::compile_with_definitions or compile_module_with_definitions. Definition sources contain only definitions, for kinds and schemas, and cannot declare graph instances or paths. Supplied and user definitions share one inheritance and validation system. Forward references across sources are allowed. Reserved names, unknown bases or schemas, inheritance cycles and cross-construct extension remain errors, and so does a name defined twice by the author or twice by one provider. A provider's kind also has a qualified name, the provider's identifier, a dot and the kind, as in world.sentence, written wherever a kind is named. A bare name means the author's kind when the author defines one, and the provider's kind otherwise. So an author may define a kind under a name a provider uses, and reaches the provider's kind by its qualified name. Inside a provider's own definitions a bare name means that provider's kind. A bare name that two providers define and the author does not is an error where the author writes it, and the message gives the qualified names. A provider's kind that shares its name with another definition is known by its qualified name alone, in messages and wherever a kind's name is read as a value. Unknown instance kinds are errors. Source ranges retain local byte offsets and a source index, with user source at zero and definitions in caller order starting at one. Models retain source names and resolved kind identities. Empty user source follows the explicit allow_empty policy independently of supplied definitions, and supplied kinds are still validated when empty user source is allowed. No package loading, provider execution or external I/O occurs.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("kind.contracts"),
        summary: "Kind schemas describe configuration and data. Kinds check their structural and value rules and describe traversal, nesting, routing, instances and joins. Derived kinds inherit those answers and may add restrictions. Schemas add schema entries. A provider can register built kinds with properties, fields, required and provided context keys, and inherited behavior. Computed fields and provided values use the same expression rules as authored definitions. An authored kind can extend a registered kind. Definition sources can also supply schemas.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.validity"),
        summary: "Language validation resolves references, checks registered kind schemas and function signatures, and enforces definition-time graph constraints. A standalone graph is valid without an agent or scorer. Walking, generation, builds, writes and syncs check the capabilities and materialization obligations they consume.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.lowering"),
        summary: "Compilation registers declarations before resolving endpoints and field dependencies. Each vertex, edge, split and join has a model-local identity. Names and source paths do not create implicit containment edges. Root and attached paths preserve authoring structure alongside the flattened graph tables.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.fields"),
        summary: "Every instance kind is a built-in or a declared kind. An unknown kind is an error at the kind name. Properties are strict for every kind except the root vertex kind. A built-in accepts its fixed configuration properties, edge kinds also accept guard, weight and max_traversals, and a declared kind accepts those of its base plus its own. Content fields are strict for a closed vertex kind and free for an open one. The built-in vertex kinds are open. A declared vertex kind is closed unless it sets open. A closed kind still holds free-form content under a declared field of type any or object. Duplicate properties or body keys are errors. The body keys props and kind are reserved. A missing authored field is an error, while a context read names a declared key. An unknown name reports the nearest declared name when one is close.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.accessors"),
        summary: "Vertex fields use vertex.field or (vertex).field, and self refers to the owning vertex. Every configurable element exposes .props. Every vertex, edge, split and join exposes .kind, a reference to the definition of its kind. Two kinds are equal when they are the same definition, so a derived kind is not equal to its base. Use a kind constraint in a pattern to include descendants. Directed edges expose .source and .target. Undirected edges expose .left and .right in authored order, independent of traversal or pattern orientation. Both expose residual .scope. Splits expose .source and .branches, with no singular target. Within directed edge properties, source and target resolve their endpoints. Within undirected edge properties, left and right resolve their endpoints. Using the wrong orientation accessors is an error. Split properties expose source.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.branches"),
        summary: "Split kinds follow the workflow patterns: parallel is the parallel split, exclusive is the exclusive choice and inclusive is the multi-choice. A split's .branches is an ordered array of branch arrays containing exact edge handles. Each branch has one step with one or more parallel edge declarations. Taking a branch reaches each distinct target once while retaining every edge identity. |split|.|edge| requires direct membership in that split. Selector membership is checked against branch target identities, including statically resolved aliases.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.joins"),
        summary: "Join kinds follow the workflow patterns: synchronize is the synchronization, multimerge is the multi-merge, discriminator is the discriminator and partial is the partial join. A join requires a kind and preserves its explicitly listed input edges and target. The input references go in brackets before the connector. Its header takes an optional name, the join kind and optional properties that hug the kind. A named join can be referenced as |j| and a named input as |j|.|input|. Properties belong to the join, not its target, and use the ordinary expression rules. Context reads in those properties belong to the join. Inputs of an attached join belong to the attached split. Root joins can join separately declared edges. An input written as (source)-|name:control|-> creates an incoming directed edge whose target is the join. Traversing that edge records an arrival. When the join fires it arrives at its target. A referenced edge is traversed. An inline delivery edge starts at the join and its target receives the combined context. A directed edge ending at the join has no target result. Built-in joins accept control and call inputs. Data delivery requires a receiving field, so a direct data edge to a built-in join is rejected. Overlapping input sets on sibling joins are allowed and do not create implicit edges between their targets. Built-in join input lists contain distinct edge identities. Grouped joins use correlate as an explicit group key when supplied, otherwise a runtime consumer must supply the group. Independent groups must not be combined implicitly. Each input has an ordered queue within its execution group and correlation partition. Group closure occurs when no runnable or in-flight work can produce further arrivals, not through silence or elapsed time. A waiting join alone does not keep the group open. An agent execution owns the default group, each iteration owns a nested group, and loop iterations preserve their group. Correlation partitions a group without extending its lifetime. The kind determines the combination behavior, properties configure it.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.join-scope"),
        summary: "Join targets explicitly read context.arrivals records with edge and value keys. Joins do not merge arrival values into target fields. multimerge and discriminator inherit the forwarded arrival scope. synchronize, partial and reduce combine contributing scopes. References shared by those scopes resolve only when they identify the same occurrence. Different occurrences of one definition are ambiguous, rather than selecting whichever completed last. Targets disambiguate through explicitly carried arrival values. Mocking processes arrivals deterministically in scheduled order.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.bindings"),
        summary: "Constant values fold during compilation. Dynamic fields retain binding identities through aliases, collection access and interpolation. Explicit nested object keys have independent bindings, permitting sibling dependencies without duplicate sampling. The model prescribes no occurrence lifetime, evaluation scheduler or automatic scope merge.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.cycles"),
        summary: "Control forms a control flow graph, and a loop is a natural loop: a back edge returns to the loop header, which dominates its source. The planner follows control edges from the selected root. An edge returning to an active ancestor starts a new iteration when the target dominates the source. Either direction of drawing gives the same return. An irreducible loop, a reachable cycle with more than one entry vertex, is valid as a graph and yields a planning diagnostic identifying the incoming control edges. Graph cycles do not permit circular field dependencies. Each traversed back edge creates a fresh target occurrence and evaluates its outgoing paths again. source denotes the current occurrence and target the new occurrence. An explicit data edge supplies values before target evaluation, with no implicit copying of prior fields. max_traversals is an optional nonnegative integer bound on traversals of that edge within its execution group. A qualifying traversal beyond the limit fails rather than silently terminating. Mocking also stops a back edge that sets no max_traversals after 10000 traversals. Cycle edges can be split branches and do not implicitly suppress other outgoing edges. Exclusive splits express mutually exclusive retry and exit paths. context.history exposes completed earlier occurrences in the current execution or repetition batch and excludes in-flight occurrences. It is readable on every vertex. Its view is fixed when the reading occurrence starts, even when its fields are evaluated later.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.guards"),
        summary: "The guard edge property requires a boolean value, with context-dependent checks deferred to evaluation. Inclusive splits allow overlapping guards. Parallel splits prohibit guards. Exclusive splits without weights require pairwise disjoint branch guards. The current proof handles constants, aliases, negation, conjoin and disjoin over up to twelve distinct atoms. Equality to distinct scalar literals on the same subject is mutually exclusive. Equality and inequality, and complementary numeric comparisons at the same bound, share normalized predicates. Shared bindings retain draw identity and independent function calls remain distinct. General arithmetic interval reasoning is not performed. Unproved disjointness is a validation error. Exhaustive coverage and defaults are not required.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.pattern_constraints"),
        summary: "A pattern is a graph pattern matched against the graph by subgraph matching. A slash-delimited pattern combines comma-separated paths. The all kind matches every path with shared bindings, any matches each alternative, and none requires that every alternative be absent. A none group contributes no names and no elements. A name bound inside it is local: its filter can read that name together with the outer captures, and nothing outside the group can. The filter decides which matches count, so the group holds when no match passes. A local name still binds an element distinct from every other named capture, and an unnamed endpoint may coincide with one. The shortest property keeps all matches tied for the least total cost across the paths in the group. Use true to count edges or a string to sum that constant numeric property on every matched edge. A plain endpoint references an existing element, including scoped and indexed graph members. A typed endpoint binds a local name. It ranges over every element of the graph the pattern is written in, at any depth, and over the graphs around that one. Each instance of a graph definition is searched with its own vertices and edges, and the body of the definition is not. Parentheses match vertices. Pipes match edges, splits and joins. A step can start or end at any of these identities. A kind constraint includes descendants. Write :=kind to require the exact kind, including before a repetition count. Select that vertex with .(name) or that edge with .|name| after the final slash. In a value expression, a pattern without access returns one record of named captures per match. Named routes contain vertices and edges in traversal order. An any arm exposes its own bindings. Selecting a capture requires it to be available in every possible arm. Patterns search instances by default. The from property set to the string definitions searches definitions and their declared relationships throughout the pattern. In that source (k:edge) binds an edge definition and (road) refers to the definition named road. Kind names resolve before matching begins. Constant properties constrain the element. Runtime-dependent matching is rejected. Each edge constraint in a step matches a distinct edge with the same endpoints, respecting its direction. A backward step <-|:kind|- follows a directed edge from its target to its source. Paths in an all group may share vertices by name. Different names bind distinct elements. An undirected pattern matches either endpoint orientation while retaining the selected edge identity and authored left and right endpoints. Patterns do not declare graph elements.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.pattern_query"),
        summary: "The from and shortest properties say how the search runs and hug the quantifier. The query over the matches is its body: filter, group, select, having, distinct, order and limit. A key written in the wrong place is an error. Field order has no effect. Each group filters its matches before shortest retains every least-cost tie. Nested groups inherit outer captures and accept filter and shortest. The filter of a none group applies to the matches it rules out. The outer query then groups, projects, applies having, removes duplicates when distinct is true, orders stably by the listed asc or desc keys, and applies a nonnegative integer limit. A key groups graph references by identity and fields by value. A named key object exposes its fields. The default grouped record contains the key and the original records in members, a reserved key name. Select accepts an expression per row or group. Grouped captures outside the key require aggregation. With no group property an aggregate projection operates on the entire stream, including an empty stream. Explicit grouping over an empty stream yields no groups. Having and order may read selected fields. Distinct keeps the first equal value.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("expression.validation"),
        summary: "All operands and conditional arms receive static validation even when runtime evaluation would skip them. Residual logical operators and conditional expressions preserve runtime short-circuit behavior. Function calls remain expressions in the compiled model. A run evaluates language functions and asks its environment for draws and provider function results. The provider handles attachments and domain validation.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.names"),
        summary: "Named vertices, edges, splits and joins share a namespace within their containing graph or at the file root. Forward references are resolved after declaration registration. The names self, source, target, left, right, context, true, false and null are reserved for contextual references and literals, including when quoted. They cannot name graph declarations or comprehension bindings. Property and content keys may use these names.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.references"),
        summary: "References preserve graph identity through aliases, statically selected collection elements and constant conditional expressions. Vertex endpoints must resolve statically to vertices, join inputs to exact edges. Both vertex and edge boundaries accept reference expressions, including fields and array indexes. A standalone quoted name inside a boundary looks up that graph name. Dynamic endpoint or input selection is rejected. Referencing an existing edge does not redeclare it or change its endpoints. Properties can read configuration from another edge through its reference.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.placement"),
        summary: "Instance bodies and properties contain fields, never declarations. Kind declarations are separate root statements. Properties configure elements, bodies supply contents. Properties hug what they configure with no space before the brace, as in kind{key: value}, and after a count they hug the bracket, as in kind[2..4]{key: value}. A brace group after a space is the body, as in kind {field: value}. The order is kind, bracket, properties, body, and each part is optional. This holds for a vertex, an edge, a split, a join, a port and a pattern. A vertex body sits inside the parentheses ahead of any members. A port's body is its payload and a pattern's body is its query. Two spaced brace groups are an error, and so is a body that hugs the properties. A name its kind declares as a property is an error in the body, and a field is an error among the properties. Vertex kinds and action kinds declare fields. An action is an edge whose kind extends action, and its body holds what the action carries. A body on any other edge, on a split or on a join is an error.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.container"),
        summary: "A graph declares comma-separated paths inside its parentheses. Its local names shadow outer names, and its body can read local fields. Outside a named graph, append .(name) for a vertex or .|name| for an edge. An edge declared inside a graph has both ends inside. Open entry and exit edges connect the graph boundary to its contents. Incoming control starts each entry. After the internal paths have run, outgoing control continues once if any exit was reached. A graph receiving control needs an entry and one sending control needs an exit.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.composition"),
        summary: "A state marked urgent: true allows no time to pass while it is active. Shared actions must be ready at entry to leave it. A composition is a vertex whose components are graphs walked together as one automaton, as interface automata are composed. Each component is one declaration inside the parentheses, an instance of a graph kind, and no edge joins two components. A component is sequential: the vertices its entry leads to are its states, the entry leads to the state it starts in, and a state with an exit is one it can finish in. A vertex written in a component that the entry does not lead to is a state variable of the component. It is no state and takes no action, the component reads it by name, and no other component can. A vertex written in a composition that is not a graph is a state variable of the composition. It has no actions, so it is no component, every component reads it by name, and an edge may join it to another state variable but not to a component. A state variable is read as written wherever it is read, and from outside through the graph that declares it, as (conversation).(user).(belief). An edge whose kind extends action is an action, and the component's kind states with emits, accepts and times which actions the component emits, which it accepts and which it times. Naming an action kind covers every kind that extends it. Every other edge that carries control is an internal action of the component. A state takes at most one internal action or emits at most one action, unless an exclusive split chooses among them by guard and weight. Accepted actions are written outside a split and are alternatives. A state with an exit takes no internal action. What a state calls runs inside it. An action one component emits and another accepts is shared: both components move at once, and the action is hidden from whatever is outside the composition. The accepting edge matches when the emitted kind is its kind or extends it, and weight chooses among several that match. A component that times an action takes no part in it, as a component cooperates on an activity it does not perform in a stochastic process algebra. The action happens only where the component that times it has an edge for it, that component moves with it, and the action is not hidden by being timed. Edges for a timed action are written outside a split and are alternatives, as accepted ones are. Components compose only if no action is emitted by two of them, accepted by two of them or timed by two of them, no component both emits and accepts one action, and no component times an action it emits or accepts. A component times an action that a component beside it in the same composition emits, and timing an action that none does is an error. A composition is itself a component wherever a graph is: it emits and accepts what its components do less what they share, and an action exchanged inside it cannot be used by another component. Compilation walks the product of the components from their initial states, taking every guard to be true. It rejects a reachable state where a component emits a shared action that the accepting component cannot accept there, naming both states and the action, and a reachable state where no component can move and some component is not at an exit. The check covers 65536 product states. A provider that keeps time says which states keep it and how long one visit to such a state takes. A step of a component waits on the timer of the state the component is in, and an emitted action waits also on the timer of the state each component that times it is in. A component settles on one step among those open to it, by guard and weight, and keeps to it while it stays open. Steps that wait on no timer go first and take no time: the component that moves is drawn in proportion to the rate property of each, a number that is 1 when omitted. When every step waits on a timer, the timers run at once, the step whose timers finish first is taken, the time it took is the time that passes, and the other timers keep what they have left. A timer that no step waits on gives up its time. An action that is timed at more than one level of nested compositions waits on each. When the provider supplies clock windows, an action happens at the first instant after all its timers are ready that satisfies the emitter, an accepting edge of its partner and a matching edge of every timing component. Each source invariant must hold continuously until then and each destination invariant must hold on arrival. A shared endpoint counts if every participant includes it. An action with no common instant is unavailable. A component that only times actions holds no composition open: it needs no exit, and the composition ends without it. Outside a composition, a step that keeps time takes it where it stands, and what follows it starts that much later. A composition ends when every component that emits or accepts an action is at an exit and none of them can move, and control then continues from it. A guard that leaves an emitted action unaccepted during a run, or stops the components short of their exits, fails that run. An action edge writes the fields its kind declares in its body, computed where the emitter is. context.actions is available on a composition and everything inside one. It lists the actions its composition has seen in order, each an object with kind, component and the action's fields, as the list stood when the reading state was reached, so its last entry is the action that led there. A composition's own body sees the whole list. A value inside a composition that reads a state of a component reads the latest time that state was reached. context.history followed by the name of a state, read inside the composition, lists a record for each earlier time that state was reached, oldest first, and is empty before the state is reached, so a state that may not have run yet is read through it. A state also reads what it has run itself, such as a vertex or a composition it calls, so an action it emits may carry what that came to. An action kind cannot be named action, which is reserved.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.keeper"),
        summary: "A provider may declare a vertex kind that keeps state, as an extended finite state machine keeps variables beside its states. A timing state marked urgent: true allows an immediate move only. A guard can hold at a single instant, even between observations. If time cannot advance and no move is possible, the error identifies the blocked state. An internal control edge of a keeper graph may carry a reset array of distinct references to clocks of that keeper. The provider checks the references. The guard reads the old clock values. Taking the edge resets the listed clocks to zero together before the destination invariant is checked. Such a vertex is a keeper and is written like a composition. Its body states the variables it keeps and the value each starts with, written out in full with nothing read or drawn. Each declaration inside its parentheses is an instance of a graph kind or a state variable. A declaration inside the parentheses of any other vertex kind is an error. A graph of the keeper that accepts actions says how it behaves. A step that the provider says a keeper answers names an action as text, and the edges for that action in the keeper's graphs are offered to it in the order they are written. An offered edge is taken when its graph stands in the state the edge leaves and its guard holds. A provider may let the calling step guard on the keeper's clocks. That guard and a clock guard on the accepting edge constrain the same instant. The call waits for the earliest common instant, reconsidering its windows after clock resets. The body of such an edge is a guarded update. reply is what the step is answered with, error is what it is told went wrong, and every other entry changes a variable. An entry whose key is a variable gives it a new value. An entry whose key is a place inside one, a name followed by indexes and members as in stock[item].count, changes that place and makes it when it is not there. Inside the edge a variable is read by its bare name, a graph of the keeper by its name, and what the step asked with by the name of the action, as in take.count. Every value on the edge is worked out from what the keeper held before the edge was taken, then the changes are made together and the graph moves to the target of the edge. An edge whose body states only error refuses the step when it is taken and is passed over when its guard fails. Any other edge that states error answers with it when its guard fails, and one that states none is passed over. When no edge takes the step it is told the keeper cannot take it now. A step a keeper answers states neither what it is answered with nor what went wrong. A provider may name an entry that says how long an answer takes. On an edge it times the answers that edge gives, a refusal included. As a property of the keeper it times every answer no edge times, and it is written in the keeper's terms as an edge is. A step that states its own length keeps it. A change written anywhere but on such an edge is an error. A graph of the keeper that accepts nothing and keeps time is a timing graph. It moves by the keeper's clock alone, each of its states states fields, and the name of the graph followed by a field reads what the state it stands in states, worked out where it is read, so every state states each field that is read. A step outside the keeper reads only that. Timing graphs of a keeper share its clocks. The earliest proposed move fires first, with ties in declaration order. Other moves keep their proposed times while eligible. A reset must preserve the current invariants of the other timing graphs. A state that keeps time may state how far from the start of the clock it is entered, and it is entered once. What a keeper holds lives for one run: every run starts from what the body states, and calls from overlapping traces reach the keeper in order of call start time. A call updates records at that instant. Calls at the same instant follow trace index order. Each call keeps its own reply even when another call changes the same record before the first finishes.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.vertex-set"),
        summary: "A vertex set contains distinct vertex declarations or references. An edge incident to a set is one short hyperedge. Its hyperedge accessor is true. A binary edge between ordinary vertices has hyperedge false. The filter property can test e.hyperedge and select can return e. An edge retains its declared kind. The explicit edge kind hyperedge requires at least one set endpoint. A representative vertex in an incidence graph has its own identity and matches (h:hyperedge). Directed hyperedges expose tail and head lists. Undirected hyperedges expose a vertices list. Control arriving at a set reaches each member.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.definitions"),
        summary: "A graph definition carries local statements. Its body is checked whether or not anything instantiates it. Each instance creates fresh vertices and edges for those statements and uses the same entry, exit and member access rules as an inline graph. Definitions and instances can refer across files. Recursive instantiation is an error.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.families"),
        summary: "A count after a pattern kind records exact or inclusive repetition bounds, including open bounds. A counted edge tests its vertex constraint at the last hop. A nested counted group repeats all its constraints. Separate consecutive closing slashes with whitespace because // starts a line comment. A trail may revisit a vertex and uses each edge at most once. A repeated name captures each matching element. A bound name generates one member per integer in its inclusive interval. Each end of the interval is an expression that works out to an integer during compilation. It may use arithmetic, the functions len, min, max, abs and clamp over constants, and the variables of earlier brackets in the same header, so [i in 0..3][j in 0..i] generates a triangle. It cannot sample or read a field, a pattern or context. Group a conditional with ${ }. Bindings are in scope for its properties, body and remaining edges. An indexed header without a kind selects existing members. Families follow graph and module scope. Descending intervals generate no members. Compilation permits up to 100000 index iterations per module. Consecutive brackets add dimensions, with the first index varying slowest. A bare family and its members accessor give the ordered array of references.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.module"),
        summary: "A module can contain several files. Each file parses independently. Top-level instance names share the root scope across files, and a file can refer forward to any other file. Directory inputs include the .bt files immediately inside the directory.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.providers"),
        summary: "A module declares the providers it is written with. A declaration is a root statement of a name and the kind provider alone, as in (agent:provider);, and the name is a provider's identifier. It declares no vertex and takes no name from the instance namespace. One declaration anywhere in a module covers every file, and a declaration may be repeated. A declared provider brings the providers it stands on. A host that offers several providers compiles through semantics::compile_declared, which gives a module the kinds and functions of the providers it declares and no others. The kind or function of a provider the module does not declare is an error where it is written, and the message names the provider to declare. A module that declares none is checked against the language alone. An unknown provider is an error at its name. A declaration with indices, properties, a body or contents is an error. A caller that compiles for one provider through semantics::compile_files reads the declarations, keeps every kind and function in scope and passes over a provider it does not have. Models retain the declared providers and the ones those stand on.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.attachment"),
        summary: "Indentation attaches continuation lines. Aligned edge and split lines share an origin, the last vertex of the nearest shallower line. A line indented deeper continues from the last vertex of the line it sits under. Indentation also attaches selectors and joins to splits. Selectors must select the opposite endpoints of branches in their attached split. Split origin determines the branch target even for undirected edges.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.dependencies"),
        summary: "Field reads form a dependency graph, which must be acyclic. Circular field dependencies are errors, independently of control-flow cycles.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.patterns"),
        summary: "Element-consuming positions require an explicit accessor or an element-valued select. A join takes edges. A subgraph takes vertices and edges and requires their endpoints as members. A singular accessor or endpoint needs exactly one distinct identity. An accessor spread collects distinct identities in traversal order. A select expression returns an array preserving multiplicity.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.rewrite"),
        summary: "A rule is a graph rewriting rule: a left side to match and a right side to apply. A rule matches a shape during compilation and applies its right side once for each complete match. A rule written at the root reaches into every graph and every instance of a definition. The right side may add a path, set properties on a matched vertex or add body fields. A field already present cannot be added again. A port take in an added field creates an ordinary data edge. All rule patterns match the same graph before any replacements. Multiple rewrite assignments to one property are an error. A right side beginning with ! removes a captured vertex, edge or named path. An edge disappears when it loses an endpoint. A join loses removed inputs and disappears when its target or all inputs disappear. Isolated vertices survive. A set inside a pattern selects each unordered combination of distinct vertices once. Separate paths can bind ordered pairs. A created edge retains its when property.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.calls"),
        summary: "A directed calls edge places its target inside its source on every traversal. Kinds derived from calls inherit this behavior. The edge provides the parent context key to the target.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.cancellation"),
        summary: "A directed cancels edge withdraws pending work at a vertex, edge, graph or subgraph in the current run. Completed occurrences keep their values. A discriminator or partial with cancel_remaining set to true cancels outstanding inputs when enough distinct inputs have arrived. The default is false.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.transition"),
        summary: "A transition is a construct of its own, the transition of a workflow net: bracketed inputs that fire together into bracketed outputs. Its kind is transition or a kind that extends it. Its input side is a join and its output side is a split. The join property names the join kind and defaults to synchronize. The split property names the split kind and defaults to parallel. A kind that extends transition can state other defaults for both. The configuration properties of the two sides share the transition header. Each firing of the input side activates the output side. A transition with one output is a join and a transition with one input is a split, so those keep their own forms.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.timed-control"),
        summary: "A control edge can wait for a named external event, a delay in seconds after its source finishes, or both. The event property takes a string. The after property takes a finite nonnegative number. A guard also has to hold. A call runs inside its source, so after is invalid on calls and kinds derived from it.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.rank_and_partition"),
        summary: "An edge rank is a constant integer. Smaller ranks come first across eligible edges from the same source, including edges in different splits. Equal ranks retain source order. A partition on a graph or subgraph lists vertex kinds. Each vertex must derive from exactly one listed kind. Edges may stay within a part unless a class requires independent parts.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.classes"),
        summary: "The class array lists predicates on the selected graph. Ordinary predicates require binary edges between vertices. An explicitly represented incidence graph is eligible. A tree is connected and has no underlying cycles. A forest has no underlying cycles. A dag has only directed edges and no directed cycles. A simple graph forbids self-loops and parallel edges. The complete class requires exactly one undirected edge per distinct pair. The complete-digraph class requires exactly one directed edge in each direction per distinct pair. Both forbid loops. The entry {kind:\"complete\", on:\"underlying-simple\"} forgets orientation, drops loops and collapses parallel pairs for that predicate alone.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.colorability"),
        summary: "The bipartite class asks whether a two-coloring exists. With partition it checks that the two supplied parts are independent. The multipartite class checks independence of the supplied parts, or takes an explicit color limit. For example, {kind:\"multipartite\", k:3} asks whether at most three colors suffice. An explicit k must be a positive integer and agree with the number of supplied parts when both are present. Adjacent vertices need different colors regardless of edge direction. Components may choose colors independently. Isolated vertices are valid, parallel edges add no restriction and loops prevent coloring.",
    },
    RuleDesc {
        tags: &[],
        id: Id::new("graph.context"),
        summary: "A context read is context.key with any further path. It remains a residual value owned by its graph element. A consumer supplies the value, unless the definition that provides the key gives it one. A required key may state a constant default, as in -|:requires{tone: {type: \"any\", default: null}}|->(context). The key is then read as that default by an element nothing supplies the key to, and where the default is null a test of the key against null takes its arm when the shape compiles, so such an element asks its consumer for nothing. Kinds and schemas declare the keys. requires lists the keys an element reads itself. provides lists the keys an element supplies to what it leads to, and the element does not read them itself. An element may read a key that its kind requires or that reaches it. The language supplies context.actions on a composition and everything inside one. The keys a split kind provides reach each branch edge and branch target. The keys a join kind provides reach its target. The keys a vertex kind provides reach the edges and splits that leave the vertex. The keys an edge kind provides reach the edge's target, for any edge kind, and the edge does not read them itself. Keys that reach a vertex continue along every edge that carries control, including loop-backs, and through a join to its target. Other edges supply only their own keys. An edge or split reads what its source carries. An edge carries what its source carries together with the keys its own kind and its split provide, and a join reads what its input edges carry. A vertex reached by several paths may read a key that any of them carries. When one path holds several providers of a key, the nearest provider supplies it. On a single step an edge kind is nearer than its split, a split is nearer than its source vertex, and a join kind is nearer than its input edges. Models retain, for each vertex and each key that reaches it, the nearest supplier on every path. A consumer decides what several suppliers mean. A provided key may carry a value, written value: expression in its descriptor. The expression is lowered once for every element of that kind, as if written on that element. self is a providing vertex, source and target are a providing edge's endpoints, and the expression may read whatever that element may read. A supplied value is checked against the declared type. Models retain each supplied value with its element and key, and a reader takes the value of its nearest supplier. Any other key is an error at the reference, with the nearest available key and the list of available keys. Only the key is checked. Deeper paths are not checked, and declared types are recorded without being enforced. context.history is defined by the language on every vertex. Its next segment names a vertex in the file, and an unknown name is an error. The check is static and does not prove that a value exists at run time. A residual .scope read on an edge is not checked.",
    },
    RuleDesc {
        tags: &[],
        id: ids::FINITE_NUMBERS,
        summary: "Every number must be representable as a finite integer or floating-point value.",
    },
    RuleDesc {
        tags: &[],
        id: ids::UNIQUE_OBJECT_KEYS,
        summary: "An object key may appear at most once in an object.",
    },
    RuleDesc {
        tags: &[],
        id: ids::STATIC_STRUCTURE,
        summary: "Collection structure must be statically inspectable where a comprehension or spread requires it. Graph handles are identities rather than collection values.",
    },
    RuleDesc {
        tags: &[],
        id: ids::KNOWN_FUNCTIONS,
        summary: "A function call may only use the functions listed in this spec and the functions the provider in use contributes. An unknown name is an error at the call, with the nearest known name when one is close.",
    },
    RuleDesc {
        tags: &[],
        id: ids::PROVIDER_FUNCTIONS,
        summary: "A provider may contribute functions. Each has a name, ordered parameters and a result type, and is called like a built-in function. The language checks the number of arguments, that each argument has an accepted type known before evaluation, that an argument is a constant where the parameter requires one, and that a constant integer lies within the bounds a parameter declares. A parameter may be optional. Optional parameters come last, and a call may leave them out. An argument with alternatives, such as a `choice` or a conditional, is accepted when every alternative has an accepted type. An argument fed by context is checked on evaluation. A provider may describe the fields of a result, and a read into such a result has the type of the field it reaches. A provider function is never folded, so its call always remains for the consumer, and its meaning belongs to the provider. A function name has one definition among the language and the providers in use, and a name defined more than once is an error at the call.",
    },
    RuleDesc {
        tags: &[],
        id: ids::OPERAND_TYPES,
        summary: "Operators require known operand types. `+ - * / %` and `< <= > >=` take numbers, `== !=` compare two strings, two numbers, two booleans, or two kinds, and `&& || !` take booleans. A provider can declare a field that also accepts an object literal on the right of a comparison. The left side can be a direct read of that field or the difference of two such reads. The provider checks the literal and the places where the comparison can appear.",
    },
    RuleDesc {
        tags: &[],
        id: ids::INTEGER_ARITHMETIC,
        summary: "Arithmetic on two integers gives an integer, and with a float on either side it gives a float. Dividing two integers drops the remainder toward zero, so `7 / 2` is 3 and `range(8, 60) / 100` is 0. Write one side as a float for a fraction, as in `range(8, 60) / 100.0`.",
    },
    RuleDesc {
        tags: &[],
        id: ids::NONZERO_DIVISORS,
        summary: "Division and remainder require a nonzero divisor; a constant zero divisor is rejected during validation, and a divisor that evaluates to zero fails evaluation.",
    },
    RuleDesc {
        tags: &[],
        id: ids::BOOLEAN_CONDITIONS,
        summary: "The condition of `?:` must be a boolean.",
    },
    RuleDesc {
        tags: &[],
        id: ids::CHOICE_ALTERNATIVES,
        summary: "`choice` takes at least one alternative.",
    },
    RuleDesc {
        tags: &[],
        id: ids::RANGE_BOUNDS,
        summary: "`range` takes exactly two finite numbers with min <= max.",
    },
    RuleDesc {
        tags: &[],
        id: ids::FUNC_ARITY,
        summary: "A function takes the arguments its syntax documents; `choice`, `weighted`, `min`, `max`, and `format` accept a variable number. `compose` accepts an optional separator.",
    },
    RuleDesc {
        tags: &[],
        id: ids::FUNC_ARG_TYPES,
        summary: "A function argument must have the documented type, known before evaluation; an argument whose type is only known during evaluation (e.g. a `choice` with mixed alternatives) is rejected.",
    },
    RuleDesc {
        tags: &[],
        id: ids::DIST_PARAMS,
        summary: "Distribution parameters are constant finite numbers: `normal` takes stddev >= 0, `lognormal` takes median > 0 and sigma >= 0, `exponential` and `poisson` take mean > 0, `pareto` takes min > 0 and shape > 0, `beta` takes alpha > 0 and beta > 0, and `chance` takes a probability between 0 and 1.",
    },
    RuleDesc {
        tags: &[],
        id: ids::WEIGHTED_OPTIONS,
        summary: "`weighted` takes at least one `[value, weight]` pair; weights are constant non-negative finite numbers, at least one of them positive.",
    },
    RuleDesc {
        tags: &[],
        id: ids::SPLIT_SEPARATOR,
        summary: "`split` requires a non-empty separator; a constant empty separator is rejected during validation, and a dynamic one fails the run during evaluation.",
    },
    RuleDesc {
        tags: &[],
        id: ids::FORMAT_TEMPLATE,
        summary: "`format` takes a constant string template with exactly one `{}` placeholder per remaining argument, replaced in order. `{{` and `}}` are a literal `{` and `}`.",
    },
    RuleDesc {
        tags: &[],
        id: ids::CLAMP_BOUNDS,
        summary: "`clamp` bounds must satisfy min <= max; a constant violation is rejected during validation, and a dynamic one fails the run during evaluation.",
    },
    RuleDesc {
        tags: &[],
        id: ids::RANDOM_LENGTH,
        summary: "`hex` and `alphanum` take a constant non-negative integer length.",
    },
    RuleDesc {
        tags: &[],
        id: ids::INDEXABLE_TARGETS,
        summary: "Indexing requires an array or object target: arrays take an integer index, objects take a string key.",
    },
    RuleDesc {
        tags: &[],
        id: ids::INDEX_BOUNDS,
        summary: "An array index must be within bounds and an object key must be present; constant violations are rejected during validation, dynamic ones fail the run during evaluation.",
    },
    RuleDesc {
        tags: &[],
        id: ids::SLICEABLE_TARGETS,
        summary: "Slicing requires an array target; slice bounds are numbers.",
    },
    RuleDesc {
        tags: &[],
        id: ids::SLICE_BOUNDS,
        summary: "Slice bounds are non-negative integers, clamped to the array length; a start at or past the end produces an empty array. Constant violations are rejected during validation, dynamic ones fail the run during evaluation.",
    },
    RuleDesc {
        tags: &[],
        id: ids::SPREAD_OPERANDS,
        summary: "A spread operand must be an array (inside arrays) or an object (inside objects) whose shape is known before evaluation. Later object entries override keys introduced by a spread, but two explicit keys may still not collide.",
    },
    RuleDesc {
        tags: &[],
        id: ids::FOR_COLLECTIONS,
        summary: "A for expression iterates an array or object whose shape is known before evaluation; element values may still be dynamic.",
    },
    RuleDesc {
        tags: &[],
        id: ids::STATIC_FOR,
        summary: "For expressions unroll during validation: a filter condition must resolve to a constant boolean and an object key to a constant string.",
    },
    RuleDesc {
        tags: &[],
        id: ids::SCALAR_INTERPOLATION,
        summary: "An interpolated value must be a string, number, or boolean. A value whose type is known before evaluation is checked then. A value whose type is not known until it is computed, such as an object indexed by a computed key, is checked when it is computed, and another type fails that run.",
    },
];
// the table of built-in kinds, read from the kinds themselves so a kind is described in one place
fn kinds() -> &'static [KindDesc] {
    fn keys(schemas: &[crate::FieldSchema]) -> &'static [ContextDesc] {
        (schemas.iter())
            .map(|schema| ContextDesc {
                name: schema.name.clone().leak(),
                ty: schema.ty.name(),
            })
            .collect::<Vec<_>>()
            .leak()
    }
    // a construct root with no summary has no contract of its own to describe
    (crate::kinds::all().iter())
        .filter(|kind| kind.base().is_some() || !kind.description().summary.is_empty())
        .map(|kind| {
            let description = kind.description();
            KindDesc {
                name: description.name.clone().leak(),
                construct: description.construct.name(),
                summary: description.summary.clone().leak(),
                provides: keys(&description.provides),
                requires: keys(&description.requires),
            }
        })
        .collect::<Vec<_>>()
        .leak()
}
const EXPRESSIONS: &[ExprDesc] = &[
    ExprDesc {
        tags: &[],
        id: Id::new("expression.values"),
        syntax: "null | true | false | number | string | [values] | {key: value} | {\"key\": value}",
        summary: "Scalars and comma-separated containers, with optional trailing commas. An object key is an identifier, or a quoted string when it is not one. A quoted key takes no interpolation.",
        examples: &["[]", "{ready: true}", "{\"content-type\": \"application/json\"}"],
        rules: &[],
    },
    ExprDesc {
        tags: &[],
        id: Id::new("expression.references"),
        syntax: "(vertex), |edge|, |split|.|edge|, /:all path/.(vertex), /:all path/.|edge|",
        summary: "Static references to graph elements and named parts of matching paths.",
        examples: &[
            "(entry)",
            "|checks|.|lookup|",
            "/:all (entry)-|:control|->(matched:task)/.(matched)",
        ],
        rules: &[],
    },
    ExprDesc {
        tags: &[],
        id: Id::new("expression.operations"),
        syntax: "${expression} | !value | -value | a + b | a && b | condition ? yes : no",
        summary: "Existing operator precedence, checked numeric arithmetic and short-circuit conditions.",
        examples: &["${1 + 2} * 3", "true ? 1 : 2"],
        rules: &[],
    },
    ExprDesc {
        tags: &[],
        id: Id::new("expression.collections"),
        syntax: "value[index] | value[start:end] | ...value | [for x in values: expression]",
        summary: "Indexing, slicing, spreads and comprehensions retain their type and bounds checks.",
        examples: &["[for x in [1, 2]: x + 1]"],
        rules: &[],
    },
];
const CONCEPTS: &[Concept] = &[
    Concept {
        name: "Instance header",
        spelling: "(lot[i in 0..2]:vertex{zone: i} {label: i})",
        result: "Three distinct vertices",
        constraint: "Name then inclusive index bindings, colon and kind, properties hugging the kind, then the body after a space, all inside the wrapper.",
    },
    Concept {
        name: "Definition",
        spelling: "+(road:edge)-|:extends|->(link);",
        result: "An edge kind",
        constraint: "Definition names are unquoted and share a namespace separate from instances.",
    },
    Concept {
        name: "Provider declaration",
        spelling: "(agent:provider);",
        result: "The kinds and functions of the agent provider",
        constraint: "A root statement of a name and the kind alone. The name is a provider's identifier, and the statement declares no vertex.",
    },
    Concept {
        name: "Directed edge",
        spelling: "(a)-|r:link|->(b)",
        result: "One edge from a to b",
        constraint: "(b)<-|r:link|-(a) declares the same orientation.",
    },
    Concept {
        name: "Undirected edge",
        spelling: "(a)-|r:link|-(b)",
        result: "One edge with two incident ends",
        constraint: "The authored ends remain left and right.",
    },
    Concept {
        name: "Parallel edges",
        spelling: "(a)-|north:link, south:link|->(b)",
        result: "Two edge identities",
        constraint: "Parallel edges share endpoints. Each header can carry properties.",
    },
    Concept {
        name: "Split and join",
        spelling: "=|fan:parallel|=>[-|r:control|->(b)]",
        result: "A split or join and branch edge",
        constraint: "Join inputs precede the header, as in [|r|]=|j:synchronize|=>(c). Reference a named split or join with pipes.",
    },
    Concept {
        name: "Transition",
        spelling: "[|r|]=|gate:transition|=>[-|:control|->(b)]",
        result: "A join that fires its output branches",
        constraint: "Input edges precede the header. The default join synchronizes arrivals and the default split runs all branches.",
    },
    Concept {
        name: "Pattern header",
        spelling: "/route:all{shortest: true} (a)-|:link|->(b)/",
        result: "One record per surviving match, with a named route",
        constraint: "The optional name precedes the mode. Repetition follows the mode, then the properties from and shortest hugging it, the query body after a space and the paths inside the slashes.",
    },
    Concept {
        name: "Graph boundary",
        spelling: "(g:graph -|:entry|->(a:vertex)-|:exit|->)",
        result: "A graph with a local vertex",
        constraint: "Entry and exit connect the exterior to interior control paths.",
    },
    Concept {
        name: "Graph member",
        spelling: "(g).(a)",
        result: "The vertex a in g",
        constraint: "Names belong to the containing graph. Another graph can have its own a.",
    },
    Concept {
        name: "Edge reference",
        spelling: "(g).|handoff[2]|",
        result: "One indexed edge in g",
        constraint: "Plain |handoff| and indexed |handoff[2]| use the current scope. Resolution checks category at use.",
    },
    Concept {
        name: "Higher-order endpoint",
        spelling: "(policy)-|:link|->|road|",
        result: "A link to an existing edge",
        constraint: "In a pattern |r:link| binds a matching endpoint. |road| requires the known identity.",
    },
    Concept {
        name: "Directed hyperedge",
        spelling: "(:set (a), (b))-|h:link|->(:set (c), (d))",
        result: "One edge from a tail set to a head set",
        constraint: "e.hyperedge tests structure. An incidence representation has a separate vertex identity.",
    },
    Concept {
        name: "Supplied bipartition",
        spelling: "{partition: [\"buyer\",\"seller\"], class: [\"bipartite\"]}",
        result: "A checked vertex partition",
        constraint: "Each vertex matches exactly one side by ancestry. Each side must be independent. Partition alone permits internal edges.",
    },
    Concept {
        name: "Graph selection",
        spelling: "(network:subgraph (a), (b), |road|)",
        result: "A vertex selecting the existing members",
        constraint: "Supply both endpoints of every ordinary edge. The same members can belong to several selections.",
    },
    Concept {
        name: "Give and receive",
        spelling: "total: ~|bill:data {17}|~>",
        result: "A named wire carrying 17",
        constraint: "Properties hug the wire kind and the spaced braces are the payload. total: <~ receives the predecessor’s same-named field.",
    },
    Concept {
        name: "Payload",
        spelling: "~|:data {{}}|~>",
        result: "An empty object",
        constraint: "Omitting the payload or writing {} sends null. {id: 17} sends an object.",
    },
    Concept {
        name: "Relay",
        spelling: "total: <~|bill:data total|~>",
        result: "The incoming value forwarded",
        constraint: "The header describes the incoming wire. inputs can select explicit sources and wire references.",
    },
    Concept {
        name: "Inherited and exact kinds",
        spelling: "(t:town)-|r:=road|->(:town)",
        result: "Vertex and edge captures",
        constraint: "The vertex constraint includes descendants. The road constraint accepts only the declared kind. Unknown kinds are errors even with no candidates.",
    },
    Concept {
        name: "Definition query",
        spelling: "/:all{from: \"definitions\"} {select: k} (k:edge)-|:extends|->(road)/",
        result: "References to matching kind definitions",
        constraint: "The whole pattern searches definitions. The default source is instances.",
    },
    Concept {
        name: "Trail",
        spelling: "/route:all (a)-|r:road[1..]|->(b)/",
        result: "Ordered route and edge captures",
        constraint: "A trail may revisit a vertex. Each edge identity occurs at most once.",
    },
    Concept {
        name: "Match and filter",
        spelling: "filter: r.props.minutes <= 20",
        result: "Surviving match records",
        constraint: "all shares bindings, any binds its successful arm, none keeps its names to itself. Keep parallel matches.",
    },
    Concept {
        name: "Shortest",
        spelling: "shortest: \"minutes\"",
        result: "All least-cost surviving ties",
        constraint: "Filter first within each group. true uses hop count.",
    },
    Concept {
        name: "Group",
        spelling: "group: t",
        result: "One record per vertex identity with its members",
        constraint: "Grouping by t.name groups by value. Nested groups allow filter and shortest only.",
    },
    Concept {
        name: "Project and aggregate",
        spelling: "select: {town: t, roads: count()}",
        result: "One projected value per group keyed by t",
        constraint: "count() counts matches. collect(r) retains their identities. Other grouped captures require aggregation.",
    },
    Concept {
        name: "Having",
        spelling: "having: roads >= 2",
        result: "Qualifying groups",
        constraint: "Runs after projection and can read selected fields.",
    },
    Concept {
        name: "Distinct destinations",
        spelling: "select: t, distinct: true",
        result: "One reference per distinct destination",
        constraint: "Deduplicate after projection. Equal display names can belong to different vertices.",
    },
    Concept {
        name: "Order and limit",
        spelling: "order: [{desc: roads}], limit: 3",
        result: "At most three ordered results",
        constraint: "Sort stably in listed key order. Limit is a nonnegative integer applied last.",
    },
    Concept {
        name: "Result cardinality",
        spelling: "/:all {select: count()} (t:town)/",
        result: "A one-item collection, including [0] on empty input",
        constraint: "Ordinary empty queries and explicitly grouped empty queries yield []. Whole-stream collect(t) yields [[]] on empty input.",
    },
    Concept {
        name: "Element selection",
        spelling: "/:all (t:town)/.(t)",
        result: "Selected vertex identities",
        constraint: "Default rows are capture records. Select elements explicitly for membership and join inputs. A singular accessor requires exactly one distinct identity.",
    },
];

const EXAMPLES: &[Example] = &[
    Example {
        tags: &[],
        id: Id::new("example.parallel-count"),
        summary: "Count parallel roads and distinct destinations",
        note: "Two roads reach one town. roads is [2]. Each group contributes one item to the array, so destinations is 1.",
        source: r#"+(road:edge)-|:extends|->(link);
+(town:vertex);
(origin:vertex)-|north:road, south:road|->(end:town);
(report:vars {
    roads: /:all {select: count()} (origin)-|:road|->(:town)/,
    destinations: len(/:all {group: t, select: 1} (origin)-|:road|->(t:town)/)
});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.none-local-name"),
        summary: "Find the dearest roads",
        note: "The name s is local to the none group. Its filter compares s with the outer capture r, so a road survives when no other road costs more.",
        source: r#"+(road:edge{toll: {type: "number"}})-|:extends|->(link);
+(town:vertex);
(a:town)-|:road{toll: 5}|->(b:town);
(b)-|:road{toll: 9}|->(c:town);
(dearest:subgraph
    (a), (b), (c),
    /:all
        (:town)-|r:road|->(:town),
        /:none {filter: s.props.toll > r.props.toll} (:town)-|s:road|->(:town)/ /.|r|,
);"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.same-kind"),
        summary: "Pair the edges that share a kind",
        note: "Each edge reports its kind. The two sea links pair with each other in both orders and the rail link pairs with nothing.",
        source: r#"+(sea:edge)-|:extends|->(link);
+(rail:edge)-|:extends|->(link);
(a:vertex)-|:sea|->(b:vertex);
(b)-|:sea|->(c:vertex);
(c)-|:rail|->(a);
(report:vertex {
    pairs: len(/:all {filter: e.kind == f.kind}
        (:vertex)-|e:link|->(:vertex),
        (:vertex)-|f:link|->(:vertex)/),
});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.transition"),
        summary: "Publish after both reviews",
        note: "Each firing starts both outgoing branches.",
        source: "[
    (legal:vertex)-|:control|->,
    (finance:vertex)-|:control|->,
]
    =|:transition|=>[
        -|:control|->(publish:vertex),
        -|:control|->(archive:vertex),
    ];",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.cancellation"),
        summary: "Cancel a pending delivery",
        note: "The timeout cancels the delivery if it is still waiting for approval.",
        source: r#"(start:vertex)-|delivery:control{event:"approved"}|->(sent:vertex);
(start)-|:control{after:60}|->(timeout:vertex)-|:cancels|->|delivery|;"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.calls"),
        summary: "Run a nested step",
        note: "The lookup runs inside the request.",
        source: "(request:vertex)-|:calls|->(lookup:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.partition"),
        summary: "Check a two-part graph",
        note: "The two kinds identify the ends of each interior edge.",
        source: "+(place:vertex);
+(activity:vertex);
(net:graph{class: [\"tree\", \"bipartite\"], partition: [\"place\", \"activity\"]}
    (ready:place)-|:control{rank: 1}|->(start:activity),
);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.pairs"),
        summary: "Connect each unordered pair",
        note: "Three distinct vertices produce three links.",
        source: "(a:vertex);
(b:vertex);
(c:vertex);
/:all (:set (u:vertex), (v:vertex))/ => (u)-|:link|-(v);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.remove-link"),
        summary: "Remove obsolete links",
        note: "Both endpoints remain available after the link is removed.",
        source: "(a:vertex)-|:link|->(b:vertex);
/:all (a)-|e:link|->(b)/ => !|e|;",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.rewrite-property"),
        summary: "Mark every matching vertex",
        note: "The rule applies once to each vertex in the path.",
        source: "(a:vertex)-|:link|->(b:vertex);
/:all (n:vertex)/ => (n{marked: true});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.shortest-trail"),
        summary: "Select every edge on a shortest trail",
        note: "The direct edge takes one hop.",
        source: "(a:vertex)-|:link|->(b:vertex)-|:link|->(c:vertex);
(a)-|direct:link|->(c);
(v:vars {edge: /:all{shortest: true} (a)-|e:link[1..]|->(c)/.|e|});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.backward-step"),
        summary: "Declare and follow a left-directed edge",
        note: "The selected edge retains its declared orientation.",
        source: "(a:vertex)-|:link|->(b:vertex);
(b)<-|:control|-(c:vertex);
(v:vars {source_node: /:all (a)-|:link|->(b)<-|:control|-(n:vertex)/.(n)});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.terminal-vertices"),
        summary: "Select vertices with no outgoing control edge",
        note: "The inner pattern checks the vertex bound by the outer path.",
        source: "(a:vertex)-|:control|->(b:vertex);
(ends:subgraph /:all (n:vertex), /:none (n)-|:control|->(:vertex)/ /.(n));",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.counted-trail"),
        summary: "Select the two edges on a route",
        note: "The target constraint applies after both hops.",
        source: "(a:vertex)-|:link|->(b:vertex)-|:link|->(c:vertex);
(route:subgraph (a), (b), (c), /:all (a)-|e:link[2]|->(c)/.|e|);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.short-hyperedge"),
        summary: "One hyperedge connects two vertex sets",
        note: "The head of bake contains cake and smell.",
        source: "(:set (flour:vertex), (eggs:vertex))-|bake:control|->(:set (cake:vertex), (smell:vertex));",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.edge-endpoint-pattern"),
        summary: "Capture the edge governed by a policy",
        note: "The row binds r to road. A pipe reference retrieves the captured edge.",
        source: "(a:vertex)-|road:link|->(b:vertex);
(policy:vertex)-|governs:link|->|road|;
(q:vars {rows: /:all (policy)-|:link|->|r:link|/, road: /:all (policy)-|:link|->|r:link|/.|r|});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.definition-pattern"),
        summary: "Find the definitions that extend road",
        note: "The result contains the toll_road definition even before any roads are declared.",
        source: "+(road:edge);
+(toll_road:edge)-|:extends|->(road);
(q:vars {derived: /:all{from: \"definitions\"} {select: k} (k:edge)-|:extends|->(road)/});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.graph-boundary"),
        summary: "Control crosses a graph through its boundary edges",
        note: "Finishing prep lets serve run.",
        source: "(order:vertex)-|:control|->(kitchen:graph -|:entry|->(prep:vertex)-|:exit|->,)-|:control|->(serve:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.graph-members"),
        summary: "A graph exposes a result from a local vertex",
        note: "The graph body reads its own cook. A crossing edge selects cook through kitchen.",
        source: "(kitchen:graph {plated: (cook).dish} (cook:vertex {dish: \"soup\"}));
(kitchen).(cook)-|:link|->(audit:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.join-delivery"),
        summary: "A join delivers its arrivals",
        note: "The data edge starts at the join and report reads its arrivals.",
        source: "[(a:vertex)-|ready:control|->]=|gate:multimerge|=>|out:data|->(report:vertex {results: context.arrivals});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.inline-series"),
        summary: "A link selects every parallel edge",
        note: "Both parallel edges connect draft to review.",
        source: "(draft:vertex)-|:link|->|advance:control, record:data|->(review:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.edge-endpoint"),
        summary: "A policy applies to a particular handoff",
        note: "The link targets the handoff itself.",
        source: "(draft:vertex)-|handoff:control|->(review:vertex);
(policy:vertex)-|:link|->|handoff|;",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.kind-input"),
        summary: "A typed input takes a value from its predecessor",
        note: "Compilation retains the input and target identities without delivering data.",
        source: r#"+(receiver:vertex {id: {type: "string", required: true}});
(a:vertex {id: ~|:data {"p-1"}|~>}) -|:control|->(b:receiver {id: <~});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.properties-and-body"),
        summary: "Properties hug the kind and the body follows a space",
        note: "retries hugs tool, so it is a property. The spaced braces are the body. The same holds for the guard on the edge, the items of the split and the payload of the port.",
        source: r#"+(tool:vertex{retries: {type: "number"}} {input: {type: "any"}, id: {type: "any"}});
(start:vertex)
    -|:control{guard: true}|->(lookup:tool{retries: 2} {
        input: {order_id: "A-1041"},
        id: ~|:data {"p-1"}|~>,
    })
    =|:each{items: 0..1}|=>[
        -|:control|->(reply:vertex {id: <~|(lookup).id|~}),
    ];"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.property-in-body"),
        summary: "A property written in the body is an error",
        note: "retries is a property of tool, so it is written tool{retries: 2}. The space made it a body field.",
        source: r#"+(tool:vertex{retries: {type: "number"}} {input: {type: "any"}});
(lookup:tool {retries: 2});"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.kind-property"),
        summary: "Declared properties are strict",
        note: "Additional content fields are allowed, additional properties are rejected.",
        source: r#"+(record:vertex{name: {type: "string"}});
(a:record{typo: true});"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.kind-join"),
        summary: "A join kind retains its base operation",
        note: "The head names the join construct, and extends names the base whose operation the kind keeps.",
        source: "+(joined:join)-|:extends|->(synchronize);
(:vertex)-|e:link|->(:vertex);
[|e|]=|:joined|=>(:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.schema"),
        summary: "A kind has a schema's properties and fields",
        note: "The schema applies to vertex kinds. Its property hugs the instance kind and its field goes in the body.",
        source: r#"+(metered:schema{unit: {type: "string", default: "ms"}} {metrics: {type: "object", required: true}})
    -|:on|->(vertex);
+(lookup:vertex)-|:has|->(metered);
(a:lookup{unit: "s"} {metrics: {elapsed: 2}});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.schema-collision"),
        summary: "Two schemas cannot declare the same field",
        note: "The error is reported at the second has relationship.",
        source: r#"+(metered:schema {metrics: {type: "object"}})-|:on|->(vertex);
+(counted:schema {metrics: {type: "object"}})-|:on|->(vertex);
+(lookup:vertex)
    -|:has|->(metered)
    -|:has|->(counted);"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.unknown-function"),
        summary: "A call names a function the language or the provider defines",
        note: "The misspelled name is rejected at the call, with the nearest known function.",
        source: r#"(a:vertex {value: uper("hello")});"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.closed-kind"),
        summary: "A declared kind takes only its declared fields",
        note: "The misspelled field is rejected at its key, with the nearest declared name.",
        source: r#"+(record:vertex {value: {type: "number"}});
(a:record {valeu: 1});"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.open-kind"),
        summary: "An open kind takes any field",
        note: "The open header key keeps the free content of the root vertex kind.",
        source: "+(notes:vertex{open: true});
(a:notes {anything: 1});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.unknown-kind"),
        summary: "An unknown kind is an error",
        note: "Every kind is a built-in or a definition, for vertices, edges, splits and joins alike.",
        source: "(a:vertex)-|:contorl|->(b:vertex);",
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-read"),
        summary: "A split kind provides context to its branch destinations",
        note: "Each instance can read its item, index and count.",
        source: "(a:vertex {records: [1, 2]}) =|:each{items: source.records}|=>[-|:control|->(b:vertex {value: context.item})];",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-unavailable"),
        summary: "A context key must reach its reader",
        note: "Nothing upstream of b provides item, so the read is rejected at the reference.",
        source: "(a:vertex)-|:control|->(b:vertex {value: context.item});",
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-provides"),
        summary: "A schema provides context to what its kinds lead to",
        note: "The key travels along the control edge from a to b. A consumer supplies its value.",
        source: r#"+(tenant_scoped:schema)
    -|:on|->(vertex)
    -|:provides{tenant: {type: "string"}}|->(context);
+(intake_kind:vertex)-|:has|->(tenant_scoped);
(a:intake_kind)-|:control|->(b:vertex {tenant: context.tenant});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-value"),
        summary: "A schema supplies the value of the context it provides",
        note: "Every element of a kind with the schema supplies its own tenant property. b reads the value a supplies.",
        source: r#"+(tenant_scoped:schema{tenant: {type: "string", required: true}})
    -|:on|->(vertex)
    -|:provides{tenant: {type: "string", value: self.props.tenant}}|->(context);
+(intake_kind:vertex)-|:has|->(tenant_scoped);
(a:intake_kind{tenant: "acme"})-|:control|->(b:vertex {tenant: context.tenant});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.computed-field"),
        summary: "A kind computes a field for its instances",
        note: "a omits total, so it is computed from a's own fields. b writes total, which replaces the kind's value.",
        source: r#"+(order:vertex {
    price: {type: "number"},
    quantity: {type: "number"},
    total: {type: "number", value: self.price * self.quantity},
});
(a:order {price: 4, quantity: 3});
(b:order {price: 4, quantity: 3, total: 10});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.computed-field-merge"),
        summary: "An object an instance writes is merged over a computed object",
        note: "a's size is {width: 9, height: 3, depth: 1}. The kind's keys keep their place, a replaces width and adds depth.",
        source: r#"+(box:vertex {size: {type: "object", value: {width: 2, height: 3}}});
(a:box {size: {depth: 1, width: 9}});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.computed-field-extension"),
        summary: "An object an extension states is merged over the object it inherits",
        note: "a's size is {width: 9, height: 3, depth: 1}. The extension states the keys it changes, and b writes over the merged object.",
        source: r#"+(box:vertex {size: {type: "object", value: {width: 2, height: 3}}});
+(crate:vertex {size: {value: {depth: 1, width: 9}}})-|:extends|->(box);
(a:crate);
(b:crate {size: {height: 4}});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.computed-field-reads"),
        summary: "A computed field reads self and context only",
        note: "A kind does not know the graph it is used in, so the name a is rejected at b, the instance the value is computed for.",
        source: r#"+(copy:vertex {held: {type: "number", value: a.held}});
(a:vertex {held: 1});
(b:copy);"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-requires"),
        summary: "A kind requires the context its instances read",
        note: "The key is readable on every instance of the kind and is supplied from outside the graph.",
        source: r#"+(caller_step:vertex{open: true})-|:requires{request_id: {type: "string"}}|->(context);
(a:caller_step {id: context.request_id});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-edge-provides"),
        summary: "An edge kind provides context to its target",
        note: "The key reaches b across the delegated edge and continues to c along next. A consumer supplies its value.",
        source: r#"+(delegated:edge{direction: "directed"})
    -|:extends|->(control)
    -|:provides{owner: {type: "string"}}|->(context);
(a:vertex)-|:delegated|->(b:vertex {by: context.owner});
(b)-|:control|->(c:vertex {by: context.owner});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.context-edge-source"),
        summary: "An edge's keys do not reach its source",
        note: "The delegated edge provides owner to b. Nothing provides it to a, so the read is rejected.",
        source: r#"+(delegated:edge{direction: "directed"})
    -|:extends|->(control)
    -|:provides{owner: {type: "string"}}|->(context);
(a:vertex {by: context.owner});
(a)-|:delegated|->(b:vertex);"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.graph"),
        summary: "A graph with a forward reference",
        note: "The root vertex kind takes any property and field.",
        source: "(a:vertex)-|:control|->(b);
(b:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.fan-out"),
        summary: "Aligned continuation lines share an origin",
        note: "All three edges leave a. Writing them as separate statements means the same.",
        source: "(a:vertex)\n    -|:control|->(b:vertex)\n    -|:control|->(c:vertex)\n    -|:control|->(d:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.chain"),
        summary: "Deeper continuation lines chain",
        note: "Each line continues from the last vertex of the line it sits under, so the edges run a to b, b to c and c to d.",
        source: "(a:vertex)\n    -|:control|->(b:vertex)\n        -|:control|->(c:vertex)\n            -|:control|->(d:vertex);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.integer-division"),
        summary: "Dividing two integers gives an integer",
        note: "whole is 3 and half is 3.5. One side written as a float makes the result a float.",
        source: "(values:vars {whole: 7 / 2, half: 7 / 2.0});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.expressions"),
        summary: "Generic field expressions",
        note: "Constant arithmetic folds during compilation.",
        source: "(values:vars {n: ${1 + 2} * 3, items: [for x in [1, 2]: x * 2]});",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.duplicate"),
        summary: "Names are unique in their graph scope",
        note: "Both declarations use the name a at the file root.",
        source: "(a:vertex);
(a:vars);",
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.subgraph-definition"),
        summary: "Define a reusable selection",
        note: "Each instance supplies its own members.",
        source: "+(review:subgraph);
(draft:vertex);
(approved:vertex);
(legal:review (draft));
(finance:review (approved));",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.graph-instances"),
        summary: "Two independent review flows",
        note: "A crossing edge names a member in each instance.",
        source: "+(review:graph (draft:vertex)-|:link|->(approved:vertex));
(legal:review);
(finance:review);
(legal).(approved)-|:link|->(finance).(draft);",
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.composition"),
        summary: "A customer and an assistant take turns",
        note: "ask and answer are shared, so both members move on each. The lookup is the assistant's own step. The customer reads the answer as the last action when it arrives.",
        source: r#"+(turn:edge {message: {type: "string"}})-|:extends|->(action);
+(ask:edge)-|:extends|->(turn);
+(answer:edge)-|:extends|->(turn);
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:ask {message: "Where is my order?"}|->(awaiting:vertex)
            -|:answer|->(done:vertex {heard: context.actions[1].message})
                -|:exit|->,
)
    -|:emits|->(ask)
    -|:accepts|->(answer);
+(assistant:graph
    -|:entry|->(listening:vertex)
        -|:ask|->(lookup:vertex {status: "ships Thursday"})
            -|:control|->(replying:vertex)
                -|:answer {message: "It ${lookup.status}."}|->(finished:vertex)
                    -|:exit|->,
)
    -|:emits|->(answer)
    -|:accepts|->(ask);
(conversation:composition {turns: len(context.actions)}
    (user:customer),
    (agent:assistant{rate: 2}),
);"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.composition-timed"),
        summary: "A component times what another says",
        note: "pace neither emits nor accepts turn. Each turn happens where pace has an edge for it, and pace moves with it. A provider that keeps time makes holding a stretch of time, so each turn waits for it.",
        source: r#"+(turn:edge {message: {type: "string"}})-|:extends|->(action);
+(speaker:graph
    -|:entry|->(quiet:vertex)
        -|:turn {message: "hello"}|->(spoken:vertex)
            -|:turn {message: "goodbye"}|->(gone:vertex)
                -|:exit|->,
)
    -|:emits|->(turn);
+(pace:graph
    -|:entry|->(holding:vertex)
        -|:turn|->(holding),
    (holding)-|:exit|->,
)
    -|:times|->(turn);
(talk:composition {turns: len(context.actions)}
    (one:speaker),
    (beat:pace),
);"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.composition-held"),
        summary: "A member holds a belief and the composition holds the record",
        note: "The customer reads its own belief and the shared record. The assistant reads the record, and cannot read the belief. Neither vertex is a state.",
        source: r#"+(tell:edge {message: {type: "string"}})-|:extends|->(action);
+(customer:graph
    (belief:vertex {day: "Tuesday"}),
    -|:entry|->(opening:vertex)
        -|:tell {message: "It was due ${belief.day}, not ${record.day}."}|->(done:vertex)
            -|:exit|->,
)
    -|:emits|->(tell);
+(assistant:graph
    -|:entry|->(listening:vertex)
        -|:tell|->(heard:vertex {truth: record.day})
            -|:exit|->,
)
    -|:accepts|->(tell);
(conversation:composition {believed: (user).(belief).day}
    (record:vertex {day: "Thursday"}),
    (user:customer),
    (agent:assistant),
);"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.composition-illegal-state"),
        summary: "A member emits what the other cannot accept",
        note: "The caller says hello while the desk is still closed, which is an illegal state.",
        source: r#"+(hello:edge)-|:extends|->(action);
+(caller:graph
    -|:entry|->(dialing:vertex)
        -|:hello|->(talking:vertex)
            -|:exit|->,
)
    -|:emits|->(hello);
+(desk:graph
    -|:entry|->(closed:vertex)
        -|:control|->(open:vertex)
            -|:hello|->(serving:vertex)
                -|:exit|->,
)
    -|:accepts|->(hello);
(call:composition
    (a:caller),
    (b:desk),
);"#,
        valid: false,
    },
    Example {
        tags: &[],
        id: Id::new("example.family"),
        summary: "Generate three workers",
        note: "Each worker has its own tier and label.",
        source: r#"(worker[i in 0..2]:vertex{tier: i} {label: "Worker ${i}"});"#,
        valid: true,
    },
    Example {
        tags: &[],
        id: Id::new("example.missing"),
        summary: "References must resolve",
        note: "No implicit declarations.",
        source: "(missing);",
        valid: false,
    },
];
/// The supported graph language and default expression contracts.
pub static SPEC: std::sync::LazyLock<Spec> = std::sync::LazyLock::new(|| Spec {
    schema_version: 3,
    language_version: 3,
    name: "bts",
    summary: "A language for defining graphs, references and expressions without domain-specific vertex schemas.",
    surface: SurfaceDesc {
        notation: "EBNF uses quoted tokens, brackets for optional parts, braces for repetition and a vertical bar for alternatives. Layout and construct-specific checks follow the productions.",
        grammar: r#"file = { (root_path | definition | rewrite_rule), ";" }
rewrite_rule = pattern_group, "=>", ("!", ("(", name, ")" | "|", name, "|" | "/", name, "/") | root_path | "(", name, [properties], [body], ")")
definition = "+(", identifier, ":", construct, [properties], [body], [graph_path, {",", graph_path}, [","]], ")", {relationship}
construct = "vertex" | "edge" | "split" | "join" | "transition" | "graph" | "subgraph" | "schema"
relationship = "-|:", ("extends" | "has" | "on" | "emits" | "accepts"), "|->(", identifier, ")"
    | "-|:", ("provides" | "requires"), fields, "|->(context)"
root_path = (endpoint | join | transition), steps
endpoint = declaration | graph_reference | family_visit
declaration = vertex | graph | set
family_visit = ("(", family_indices, ")" | "|", family_indices, "|"), {".", member}
family_indices = name, index_binding, {index_binding}
attached_path = (selector | join | transition), steps
steps = {edge}, [split | arms]
arms = arm, {arm}
arm = edge, steps | split
vertex = "(", header, [body], [expression, {",", expression}, [","]], ")"  (* member lists belong to subgraph kinds *)
graph = "(", [name, {index_binding}], ":", holder, [properties], [body], [graph_path, {",", graph_path}, [","]], ")"
holder = "graph" | "composition" | kind  (* a kind that holds graphs *)
set = "(", [name, {index_binding}], ":set", [properties], vertex_operand, {",", vertex_operand}, [","], ")"
vertex_operand = declaration | vertex_reference | family_visit  (* resolves to a vertex *)
graph_path = ((endpoint | join | transition) | "-|", [name], ":entry", [properties], "|->", endpoint), steps, [graph_exit]
graph_exit = "-|", [name], ":exit", [properties], "|->"
header = [name, {index_binding}], ":", kind, [properties]
plain_header = [name], ":", kind, [properties]
properties = fields  (* hugs: no whitespace before its opening brace *)
body = fields  (* spaced: whitespace before its opening brace *)
index_binding = "[", identifier, "in", index_bound, "..", index_bound, "]"
index_bound = expression  (* arithmetic that works out to an integer during compilation *)
headers = header, [body], {",", header, [body]}, [","]
edge = ("-|", headers, ("|->" | "|-") | "<-|", headers, "|-"), {inline_edge}, endpoint
inline_edge = "|", headers, ("|->" | "|-")
split = "=|", plain_header, [body], "|=>", outputs
outputs = "[", branch, {",", branch}, [","], "]", {attached_path}
branch = "-|", headers, ("|->" | "|-"), {inline_edge}, endpoint
selector = "->", vertex_reference
join = "[", join_input, {",", join_input}, [","], "]=|", plain_header, [body], "|=>", [inline_edge], endpoint
transition = "[", join_input, {",", join_input}, [","], "]=|", plain_header, [body], "|=>", outputs  (* the kind is transition or extends it *)
join_input = edge_reference | pattern | vertex_operand, "-|", headers, "|->"
fields = "{", [field, {",", field}, [","]], "}"
field = (identifier | place), ":", (expression | port)
place = identifier, ("[", expression, "]" | ".", identifier), {"[", expression, "]" | ".", identifier}  (* only on an edge a keeper offers *)
port = "~|", plain_header, [payload], "|~>"
     | "<~|", (plain_header, [port_source | port_inputs] | port_source | port_inputs), ("|~" | "|~>")
     | "<~|", "|~>"
     | "<~"
payload = "{", [expression | field, {",", field}, [","]], "}"  (* the body of a giving port, spaced *)
port_inputs = "inputs", ":", "[", port_input, {",", port_input}, [","], "]"
port_input = "{", ("from", ":", port_source, [",", "wire", ":", edge_reference] | "wire", ":", edge_reference, ",", "from", ":", port_source), [","], "}"
port_source = identifier | "(", reference_expression, ")", ".", identifier
name = identifier | plain_string
kind = identifier, [".", identifier]
edge_reference = graph_reference  (* resolution checks the wrapper and the required role *)
graph_reference = vertex_reference | "|", reference_expression, "|", {".", member}
vertex_reference = "(", reference_expression, ")", {".", member}
member = "(", name, {index}, ")" | "|", name, {index}, "|"
index = "[", expression, "]"
pattern = pattern_group, [".", ("(", name, ")" | "|", name, "|")]
pattern_group = "/", [name], ":", ("all" | "any" | "none"), [count], [properties], [body], pattern_path, {",", pattern_path}, [","], "/"
pattern_path = (pattern_endpoint | relative_step | pattern_group), {pattern_step | pattern_group}
relative_step = pattern_step  (* only inside a group continuing an outer path *)
pattern_endpoint = graph_reference | "(", endpoint_header, ")" | "|", endpoint_header, "|" | "(:set", pattern_vertex, {",", pattern_vertex}, [","], ")"
pattern_vertex = "(", endpoint_header, ")" | graph_reference
endpoint_header = [name], ":", ["="], kind, [properties]
pattern_step = ("<-|", pattern_headers, "|-" | "-|", pattern_headers, ("|->" | "|-")), pattern_endpoint
pattern_headers = pattern_header, {",", pattern_header}, [","]
count = "[", (unsigned_integer, ["..", [unsigned_integer]] | "..", unsigned_integer), "]"
pattern_header = [name], ":", ["="], kind, [count], [properties]
array = "[", [array_item, {",", array_item}, [","]], "]"
array_item = ["..."], expression
object = "{", [object_item, {",", object_item}, [","]], "}"
object_item = (identifier | string), ":", expression | "...", expression
group = "${", expression, "}"
array_for = "[for", bindings, "in", expression, ":", expression, ["if", expression], "]"
object_for = "{for", bindings, "in", expression, ":", expression, "=>", expression, ["if", expression], "}"
bindings = identifier, [",", identifier]
expression = conditional
conditional = logical_or, ["?", expression, ":", conditional]
logical_or = logical_and, {"||", logical_and}
logical_and = equality, {"&&", equality}
equality = comparison, {("==" | "!="), comparison}
comparison = interval, {("<" | "<=" | ">" | ">="), interval}
interval = additive, {"..", additive}
additive = multiplicative, {("+" | "-"), multiplicative}
multiplicative = unary, {("*" | "/" | "%"), unary}
unary = ("!" | "-"), unary | postfix
postfix = primary, {"[", expression, "]" | "[", [expression], ":", [expression], "]" | ".", identifier | ".", member}
primary = scalar | template | array | object | array_for | object_for | group | call | reference
call = identifier, "(", [expression, {",", expression}, [","]], ")"
reference = identifier | graph_reference | pattern
reference_expression = expression
identifier = ascii_letter, {ascii_letter | digit | "_"}
ascii_letter = "A" … "Z" | "a" … "z"
digit = "0" … "9"
unsigned_integer = digit, {digit}
scalar = "true" | "false" | "null" | unsigned_integer, [".", unsigned_integer] | plain_string
plain_string = string_literal  (* no interpolation holes *)
template = string_literal  (* at least one interpolation hole *)
string_literal = quoted_string | multiline_string | heredoc
quoted_string = '"', {quoted_character | quoted_escape | interpolation}, '"'
quoted_escape = "\", ('"' | "\" | "n" | "t" | "r")
multiline_string = triple_quote, opener_line_end, text_lines, indentation, triple_quote
triple_quote = '"""'
heredoc = ("<<" | "<<-"), identifier, opener_line_end, text_lines, matching_delimiter_line
opener_line_end = indentation, newline
indentation = {horizontal_space}
text_lines = {text_character | interpolation}
matching_delimiter_line = indentation, opening_identifier
opening_identifier = ? exact identifier from the heredoc opener, followed only by whitespace or a trailing comma on its line ?
quoted_character = ? character before the closing quote, excluding an interpolation opener and a quoted escape ?
text_character = ? character before the matching multiline closer, excluding an interpolation opener ?
horizontal_space = ? non-newline whitespace ?
newline = ? line feed ?
interpolation = "${", expression, "}"
(* String text admits interpolation. $${ emits a literal ${. In a quoted string \" emits
   a quote, \\ a backslash, \n a line feed, \t a tab and \r a carriage return. A backslash
   before any other character is rejected. Multiline strings and heredocs take quotes and
   backslashes as written. Delimiters of multiline
   strings occupy their own lines. A heredoc closes on its opening identifier.
   << preserves content indentation and <<- strips shared indentation.
   Outside strings, # starts a comment through the end of the line. *)
"#,
        concepts: CONCEPTS,
        notes: &[
            "Adjacent punctuation in the grammar shows conventional spelling. Whitespace between tokens has no meaning except before a brace group that follows a kind, a count or the vertex name of a rewrite: with no whitespace the braces are properties, and after whitespace they are the body. Lexical operators such as <~, ~| and |~> are indivisible. The layout rules below constrain arm and attached_path repetition and legal positions. Scalar and template tokenization includes quoted, multiline and heredoc strings, interpolation, finite numbers, booleans and null.",
            "Spaces establish continuation levels, with no fixed width. A step that begins a line is a continuation line, and it is indented deeper than the line it attaches to. Aligned continuation lines are siblings. A dedent returns to an established level. Tabs are not indentation. Delimited values and strings do not create graph scope.",
            "Each arm begins a continuation line. Its origin is the last vertex of the nearest shallower line, so aligned arms share one origin and a deeper line continues the chain. Steps on one line chain, including a step that follows a vertex on the line where its body and parentheses close. A split may be an arm, and arms aligned with it after its attached paths share its origin.",
            "A definition's relationships follow the arm rules: one may sit on the head's line, and two or more each begin an aligned continuation line.",
            "One selector or join may continue a split on the same line. Another sibling requires a new aligned line. Its attachment is to the enclosing split, never the preceding sibling's final vertex. Edge lines do not align with a split's selectors and joins.",
            "A port is legal only as the entire value of a direct instance vertex content field. It is not an expression and is forbidden in properties, nested objects, arrays and schema descriptors.",
            "Vertex bodies contain only fields. Vertex declarations are legal at path origins and edge targets. No declarations occur in expression values or properties. Empty vertex parentheses are invalid.",
            "Split entries contain exactly one ordinary directed or undirected edge step. Edge lists share their endpoints but retain separate names, properties and identities. Split lists and join lists are nonempty.",
            "Root paths require semicolons. Internal entries require commas between entries on one line or multiple lines. A trailing comma is optional, including for a single entry. Array and object spreads use ...expression in an entry position.",
            "Vertex references use parentheses and edge references use pipes. Arrays use [ ], and expression grouping uses ${ }.",
            "Built-in, registered and authored kinds share one model. The language unfolds their behavior into a plan and runs it against an environment. The environment supplies inputs, draws, function results and domain values. A provider can also read a plan and its language values to generate code or supply values to another provider. Consumers report unsupported behavior at the element that requires it.",
        ],
    },
    expressions: EXPRESSIONS,
    functions: FUNCS,
    kinds: kinds(),
    rules: LANGUAGE_RULES,
    examples: EXAMPLES,
});
