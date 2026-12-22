//! What the world provider tells authors.

pub const WORKFLOW: &str = r#"## Conversations in a world

Use each over a runtime list for repeated facts. Bind context.item inside each branch. Empty lists contribute no steps. For weighted alternatives guards filter candidates before weights are read. Parallel and inclusive branches contribute in declaration order. Use synchronize on parallel inputs. For one each result per item, `[|charges|]=|:reduce{observe:"result",initial:0,combine:context.accumulator + context.arrival.value}|=>(total:vertex {gives:context.accumulator})` appends the total after those values. Empty input still gives the initial total. Field wires have a single unconditional source. A materialized subgraph can check the fixed chain of steps inside each reached group. Conditional membership is unsupported.

For bounded retries use a named step `(attempt:vertex {gives:len(context.history.attempt)+1})` and a self-return `(attempt)-|:control{guard:source.gives < 3,max_traversals:2}|->(attempt);`. A return past the bound fails. Use an agent graph for multi-step retry cycles.

A believable conversation starts from each participant's own view of the situation. The customer knows what happened to them and what they hope to accomplish. They may describe a symptom, assume the agent saw something, or discover a preference only after hearing an offer. The agent has its own evidence and limits. What the two come to understand together gives the exchange its shape.

Each contribution makes sense in light of the one before it. An explanation may settle the original question and raise a practical one. A short “yes” can be precise once an offer is clear. Someone who asks again may be pointing out that the first answer missed their concern. Earlier facts and commitments still matter when the subject changes. The exchange has a believable ending when the reader can tell why this person would stop here, whether they have what they need, know who will act next, or have decided to leave with something unresolved.

In a graph, different wordings can express the same decision, and the same words can lead somewhere different once the shared history changes. A return edge on the agent path and completed turns in `context.history` can represent a subject becoming relevant again.

A departure can be cancelled while a passenger is talking to the agent. Keep its opening status in a `fact`. When dispatch issues an update, have a step such as `notice` return the departure ID and its new status. Each time the lookup runs, use the latest completed update for that departure in `context.history.notice`, falling back to the opening status until one arrives. The first lookup can then say the train is scheduled and the second can report the cancellation. This reads the same on an agent's path with a return edge and inside a composition, where `context.history.notice` lists each earlier time the `notice` state ran. Once the agent tells the passenger, they can ask for the next train.

In the world provider, English is graph. A `sentence` is built from parts, and a split wherever there is more than one way to say something gives a speaker several wordings of one meaning. A `fact` that a split's weights read lets one person favor a way of talking across a conversation. A message with several pieces, such as a request and the reason for it, is said piece by piece by a speaker graph, and the order the pieces come in is that speaker's own choice. Where a walk is written says who knows it: beside the components of a conversation it is what is true for both, and inside one component it is what that component believes. The World definitions section describes these. The visible result is variety in how people ask, clarify and respond while the facts, permissions and tool evidence still agree.

"#;

pub const DEFINITIONS: &str = r#"## World definitions

Write `(world:provider);` at the top of a shape for these kinds and functions. The world provider represents English as graph. A `statement` is one sentence written as its grammar, and its `text` field is the sentence. It emits no span. Place it on the agent's path before the steps that read it, or make it a step of a walk. Nothing in a shape calls a function to word a sentence: a shape writes the grammar as a graph and reads the `text` the kinds give.

The grammar of a `statement`, and of each `part` of a `sentence`, is these properties.

- `subject`, with `person` (`first`, `second` or `third`) and `number` (`singular` or `plural`).
- `verb` and `complement`, which is everything after the verb.
- `tense` (`present`, `past` or `future`) and `aspect` (`simple`, `progressive`, `perfect` or `perfect_progressive`). `{verb: "look", aspect: "progressive"}` reads `I am looking`.
- `modal`, one of `can`, `could`, `may`, `might`, `must`, `should`, `will` and `would`. A modal takes the present tense.
- `polarity`, `positive` or `negative`. `{modal: "can", polarity: "negative"}` reads `cannot`, and a persona that contracts says `can't`.
- `form`: a `statement`, a `question` or a `command`. A command is said to `you`, so its subject is `you` in the second person, and it takes no modal, tense or aspect: `{subject: "you", person: "second", form: "command", verb: "check", complement: "the invoice first"}` reads `Check the invoice first.`
- `asks`, on a question: `how`, `when`, `where` or `why`. `{subject: "I", person: "first", form: "question", asks: "how", verb: "collect", complement: "my parcel"}` reads `How do I collect my parcel?`
- `polite`, `true` on a command or on a yes or no question asked with a modal. `{subject: "you", person: "second", form: "command", polite: true, verb: "check", complement: "the invoice first"}` reads `Please check the invoice first.`, and `{subject: "you", person: "second", form: "question", modal: "could", polite: true, verb: "send", complement: "the file"}` reads `Could you please send the file?`

Write a subject in lowercase unless it is a name. A sentence starts with a capital when its first word is an ordinary lowercase word, so `subject: "refunds"` reads `Refunds return to the card.` as a statement and `Do refunds return to the card?` as a question. A first word with a capital, a digit or other marks is a name or an identifier and stays as written. A `verb` is a word the provider has forms for, or its five forms written out as `{base: "reconcile", third_person_singular: "reconciles", past: "reconciled", past_participle: "reconciled", present_participle: "reconciling"}`. The provider has forms for a few hundred common verbs, and this skill does not list them. To find out whether it has one, write the verb as a word and run `bts check syntax`. It reports a word without forms where it is written and prints the object to fill in. A verb that is computed, such as one read from a `fact`, is looked up when a trace reads the sentence, so a word without forms fails the run there and the error points at the sentence.

A scorer reads a sentence the same way, by name, as in `score: context.output == expected.text ? 1 : 0`. A scorer is given only what it scores, so the sentence is written into it, and it has to be the same in every trace: a `statement`, or a `sentence` or `compound` with no split that draws and no speaker.

### Building a world beside the agent

A `walk` is something the provider builds by walking a graph. Write it as its own root statement, beside the agent and not on its path. The steps it leads to say how one instance is put together.

- The provider starts at the walk and takes what leaves each vertex in the order written, along `control` edges. Hang the steps under the walk on aligned lines, so the lines read top to bottom as the order. Reordering the lines changes what is built.
- An `exclusive` split draws one eligible branch when its edges have weights. A false guard excludes its branch before its weight is evaluated. If no eligible weight is positive, the split contributes nothing. With guards alone, it takes the branch whose `guard` holds. A split needs no join after it. The walk carries on with the next line. Write a nested split as its own statement that starts from a named step, since a branch list holds single steps.
- Each visited step hands the walk one value, its `gives` field. The walk reads them in order as `context.steps`, and its kind says what they become.
- A guard on a control edge skips the entire downstream path when false. Other paths still run.
- A `parallel` split gathers every branch in declaration order. An `inclusive` split gathers every branch whose guards hold, in the same order.
- An `each` split walks its branches once per item in a fixed or runtime list, and a split inside an iteration draws for that iteration alone. An `either` is a step that gives nothing and holds a split, so `=|:each{items: 0..2}|=>[-|:control|->(pick:either)]` with a weighted split under `pick` gives three values, each drawn for itself. Inside the split, even in a nested walk, read `context.item`, zero-based `context.index` and `context.count`. For example, use `items: desk.input.seats` and give `{seat: context.item, total: context.count}` for each ticket. An empty list contributes nothing.
- A walk can be a step of another walk. It gives the outer walk what it built, a sentence its text and an entity its attributes, and the lines indented under it are its own steps. This is how one item of a list varies and is still read by name: make it a `sentence` with a split and read `fee.text`.
- A walk emits no span and so do its steps. Joins, `calls` and cycles are rejected in a walk.

The walks the provider ships:

- A `sentence` is a walk whose steps are parts. A `part` is some of the grammar of a sentence, written with the same properties as a `statement` plus `form` (`statement` or `question`), all optional. A part sets only what it is written with, and a later part's keys win. `text` is the sentence, `clause` is its grammar, and `grammar` is the parts merged over `defaults`. Put a split wherever there is more than one way to say it: a split over `{modal: "would", verb: "like"}`, `{verb: "want"}` and `{verb: "look", aspect: "progressive"}` with one `{complement: "to change my flight"}` part gives three ways to want the same thing. A branch that changes nothing is an `either`. To start a sentence from something other than third person, singular, present tense and a statement, write the keys that change in its `defaults` field. It is a field, so it goes in the body and not among the properties: `(ask:sentence {defaults: {tense: "past"}})`.
- A `condition` is a step of a sentence that gives it an `if` clause. It is written like a statement, without a modal or a form: `-|:control|->(:condition{subject: "the desk", verb: "be", complement: "open"})` under `the guest can check in` reads `If the desk is open, the guest can check in.`
- A `compound` is a walk that joins the sentences that are its steps into one. `relation` is `and`, `but`, `or` or `because`, and `and` when left out. Each step is a `sentence` or a `statement` that states something, with no condition. With `because` there are two, the effect and then the cause. Its `text` is the joined sentence. A sentence that is already a step of another walk is joined by naming it: `(offer:compound{relation: "and"})` with the steps `(:statement{subject: "I", person: "first", verb: "find", complement: "a later flight", tense: "past"})` and `(fee)` reads `I found a later flight, and a same-day change costs 75 USD.`
- A `list` is a walk with one item for each step. `items` is what the steps gave and `text` is the items joined into one message by `paragraph`, which keeps a sentence written without its full stop from running into the next. A `statement` gives its text, so a list of statements is a list of sentences.
- A `policy` is a statement that states a rule. Define the rules an agent works under once, as the steps of a `list`, and read them wherever they are needed.
- A `fact` is one value in the world, the first its walk gives. A `given` is a step that gives the value written in `value`. `(fare:fact)` with a weighted split of `given` steps is a fare that differs from trace to trace, read as `fare.value`.
- An `entity` is something in the world with attributes: a customer, a booking, a flight. Its steps give objects and `attributes` is those objects added up, so one `given` holds what never changes and a split of `given` steps holds what does. Hand it to the step that returns it, as `output: flight.attributes`, so a tool result and the reply that quotes it agree.
- A `population` is an entity that is one of many: the customers of a shop, the accounts of a bank, the drivers of a fleet. Write it like an entity, with `size` for how many members there are, from 1 to 100000: `(customer:population{size: 200})`. Each trace draws one member, and its steps build that member, so member 37 has the same name, id and plan in every trace that draws them. A few members come back often and most are seldom seen, the way customers do. `skew` says how unevenly: left out it is 1, where the first member is drawn twice as often as the second and three times as often as the third. A greater skew leaves more to the first few, and 0 draws every member alike. `person()` makes up an object with `name`, `first`, `last` and an `email` that agrees with the name, and `company()` one with `name` and `domain`, so `(:given{value: person()})` gives a member a name. `number` is the member's own number, counted from zero. Draw what belongs to a member `per` it, as `(orders:entity{per: customer.number})`, and it stays theirs. With `per`, as in `(customer:population{size: 200, per: chat.number})`, the member is drawn once for that, so every turn of a conversation is with one customer and another conversation may draw the same one again.
- A `persona` is someone in the world. The sentences that are its steps are said its way, set by `style` as for `speaker`, and `said` is what they come to. Without `style` a persona talks as `conversational`, which contracts `I will` to `I'll`. A `statement` that is its step is said its way too. A sentence no persona leads to is said plainly, and `plain` is always the sentence as its grammar reads. What a way of talking samples, such as typos, is drawn by the seed like a split, so it is the same in data and in a generated agent. A sentence reads `context.speaker`, which is null when nothing leads to it with one.
- An `utterance` is words an author wrote in full, such as `(:utterance{wording: "That's the badge I've got open. Where is the actual ticket?"})`, for what the grammar of a statement does not reach. `text` is the wording said the speaker's way and `plain` is the wording as written. As a step of a persona it is said that persona's way. On an agent's path, where the wording depends on what the agent has done, give it its own `style`: `(said:utterance{wording: speech.wording, style: profile.value})`. With neither it is said as written.

### Entities that belong together

A `hyperedge` joins the walks it has `incidence` edges to, written `(holds:hyperedge); (holds)-|:incidence|-(traveler); (holds)-|:incidence|-(booking);`. Each entity in it reads the others through `related`, an object with one key for each hyperedge the entity is part of, holding what the other walks give: `traveler.related.holds` is a list with the booking's attributes. Name hyperedges of one entity apart. A hyperedge with a direction is read from the other side: with `{role: "input"}` on the traveler's edge and `{role: "output"}` on the booking's, the traveler reads the outputs and the booking reads the inputs.

A `setting` gathers walks under one name. Materialized constraints can check a fixed selection of named walks without selected edges. Each walk contributes one member even when its steps are empty. List the walks inside the subgraph: `(trip:setting (traveler), (booking))`. `trip.members` holds what each of them gives, by name, which is a way to hand a step the whole situation at once.

A walk reads another walk by name, wherever a value is written: in a property, as `(customer:persona{style: tone.value})`, in a guard, as `guard: plan.attributes.interval == "annual"`, and in what a step gives, as `(:given{value: {amount: plan.attributes.price}})`. This is how one part of a world depends on another.

A property of a `part` or a `statement` takes an expression like any other property, so a `complement` can be `invoice.attributes.id` or `format("invoice {} for {} dollars", invoice.attributes.id, invoice.attributes.amount)`. A subject or a complement is a piece of one sentence, so it holds no comma, question mark, exclamation mark or semicolon and does not end in a full stop. A value that does, such as the default `format_date`, passes `bts check syntax` and fails the run at the sentence. A guard can read a sentence too, such as one a persona says: `guard: ask.plain == "I need a refund."` on one branch and the same with `!=` on the other. Read `plain` there, since `text` and `said` change with the way of talking. An unweighted exclusive split needs guards it can tell apart. `==` and `!=` on one value are told apart, and `contains` beside its negation is not. With more than two ways to go, draw a `fact` and guard on its value.

An agent reads a world by name: `policies.text`, `ask.text`, or the field of a step, such as `fee.clause`. A step's own fields say what the step is, whether or not a walk visits it, so read the walk to know what was built. No edge joins the two.

A world reads the agent by name too. It reads the agent's input, as `(:given{value: {name: support.input.name}})` or in a guard such as `guard: support.input.tier == "gold"` on a branch of an exclusive split, which is how the world a caller meets depends on who is calling. It reads what a step returned, as `charge.output.amount`, which is how a receipt in the world quotes the charge the agent made. A step and the part of the world that quotes it cannot read each other in a circle.

Each walk happens once for a trace, and every read in that trace sees the same walk. To keep a walk the same across traces, say what it is drawn for with `per`, a string or a whole number. Traces that give the same value see the same walk: `{per: "run"}` draws it once for the whole run, and `{per: floor(context.trace_index / 3)}` draws it once for every three traces, such as the turns of one conversation. Without `per` a walk is drawn for each trace. A walk that is a step of another and does not state `per` is drawn for what that walk is drawn for, so a split in a sentence of a persona drawn for a conversation is the same on every turn of it. A walk that is a step of walks not drawn for the same thing has to state `per` itself.

### Traces that belong together

A `series` is several traces in a row that belong together, such as the turns of one conversation, the sessions of one customer or the runs of one day. Write it beside the agent, as `(chat:series{turns: 3})`. It has no steps and emits no span. `turns` is how many traces one series has, and left out every trace is its own. With `up_to`, as in `(chat:series{turns: 2, up_to: 6})`, each series runs for its own number of turns from `turns` to `up_to`, so a run has short series and long ones. Both are whole numbers from 1 to 256. The lengths are equally likely unless `weights` gives one weight for each, the first for `turns` and the last for `up_to`: `{turns: 1, up_to: 4, weights: [8, 4, 2, 1]}` makes most series short.

- `id` is an identifier that is the same for every trace of one series and different for the next. Put it wherever the traces should carry it, such as `metadata: {conversation_id: chat.id}`.
- `number` tells the series of a run apart and `turn` counts the traces within one from zero. `length` is how many turns this series has, and `first` and `last` say whether a trace opens or closes it. Use them to make turns differ, such as a guard on `chat.last` for the step that closes a series.
- A walk drawn `per: chat.number` is the same for every trace of the series, so the people in it keep their wording and the rules stay the rules.
- What a persona says over a series is one list, so a turn reads its own message as `customer.said[chat.turn]` and the messages before it as `customer.said[0:chat.turn]`.
- `conversation` makes the chat messages of a turn for an llm step. `input: conversation({system: policies.text, user: customer.said, assistant: helper.said, turn: chat.turn})` is the system message, every earlier message with its reply, and the message of this turn. The lists can be of any length, which a comprehension cannot take. Without `assistant` it is the user's messages alone, and without `system` it starts with the first of them. With `between`, the tool call and the tool result of an earlier turn sit between that turn's message and its reply. It is a list with one entry for each turn. Write it as a `list` drawn `per` the series whose steps are `given` lists of messages, with an empty list for a turn that called nothing, and pass `between: lookups.items`.
- A trace cannot read another trace, so what the agent replied on an earlier turn has to be in the world. Write the agent's replies as a second persona drawn `per` the series, one sentence for each turn, and return `helper.said[chat.turn]` from the llm step. Every turn then sees the same replies. A reply that quotes something quotes a walk drawn `per` the series, since a value sampled on the agent's path is new on every trace.

With `up_to`, a trace finds its place by counting series from the start of its run of 256 traces, so the last series of each run ends with the run and may be shorter than `turns`. Its `length` is the turns it has.

To end series somewhere else, declare a kind that extends `series` and states `number`, `turn` and `length` again from `context.trace_index`. A generated agent is one trace. Given `seed` and `trace` it is that trace of the run, so it can be any turn of any series, and without `trace` it is the first. A draw depends only on the seed, the trace and the split, so the same seed gives the same world in generated data and in a generated agent. Data generation takes `--seed`. A generated agent that reads a walk takes an optional `seed` and `trace` in `run`, `run_details` and `run_traced`. With the seed of a data run it builds the world of that run's first trace, and with `trace` as well the world of that trace, counted from zero. In Python they are keywords, as `run_details(seed=7, trace=3)`. In TypeScript they follow the input and the random source in order, as `runDetails(undefined, Math.random, 7, 3)`, where `undefined` takes the authored input, and a seed too large for a number is given as a bigint. An agent that reads no walk takes neither. Python raises a `TypeError` on the keyword and `tsc` rejects the extra arguments, while Node.js runs the file without checking its types and ignores them.

A function that samples, such as `hex` or `choice`, is drawn again for every trace, and a generated agent draws its own. In a walk drawn for each trace that is a new value on each trace, which is what such a walk asks for. In a step of a walk that states `per`, or of a `population`, `range`, `chance`, `choice`, `weighted`, `hex`, `alphanum`, `uuid`, `person` and `company` are drawn for what the walk is drawn for instead, like a split, so `(:given{value: {id: format("cus_{}", alphanum(14))}})` is one id for as long as the walk is the same, in data and in a generated agent. The distributions, such as `normal`, and `sample` are not drawn this way, and neither is a function written on the walk itself and not in a step, so `bts check syntax` rejects them there. Use `range`, a split of `given` steps, or `context.draws` in a kind of your own.

Use a world graph for what is true of the setting whatever the agent does: rules, facts, and what the people the agent talks to say. Keep what the agent itself does and says on its path. The provider decides what its kinds compute, and an extension changes it. Declare a kind that extends `sentence`, `list`, `part` or `policy` and state the field or the default again, such as `+(shout:vertex {text: {value: upper(self.plain)}})` with `-|:extends|->(sentence)` on the next line. A kind or an instance that states an object field again, such as `defaults`, writes only the keys it changes.

To build something of your own, declare a kind that extends `walk` and computes its fields from `context.steps`. A step is a vertex of any kind that computes `gives`, and a step whose `gives` is null adds nothing. `merge` adds up steps that give objects. A `given` states every key its author wrote, so `restored: null` on an entity is a key that is there and null, and a later step that gives the key a value replaces it. Every walk reads `context.draws`, a list of 32 numbers from zero up to one that are the same in data and in an agent given the seed. Index into them when a kind of your own samples. A key a walk's kind requires that nothing leads to it with is null, so a kind asks whether it is there with `context.key == null`. Comparing with null works for a value whose type is known only on evaluation, such as an input, a context key or what a walk gives. A literal, or any value whose type is known before then, is rejected when compared with null.

### Saying a message piece by piece

A message with more than one piece is a composition of two graphs. The speaker emits each piece as an action, and the message form accepts them. The provider ships the actions and the form.

- `say` is the action every piece extends, and its `text` field is the words of the piece. The pieces are `request`, `reason`, `outcome`, `current`, `constraint`, `answer`, `correction`, `acknowledgment`, `clarification` and `detail`.
- `message` is the graph that accepts them, and it accepts only the orders that make a message: a request alone or followed by its reason, a reason, an outcome or a constraint followed by the request, the current state followed by the outcome wanted, and an answer, a correction, an acknowledgment or a clarification alone. A detail may follow any of them.
- A speaker is a graph of your own that `emits` `say`. Its states are what has been said so far, and each emit edge says one piece and gives its words in the body. Where the order is the speaker's choice, write an `exclusive` split with a `guard` on a `fact`, so the order is drawn with the world and is the same in data and in a generated agent.
- Compose the two where the message is needed, as what a state `calls`. `paragraph(context.actions)` in the body of the composition is the message said so far, so the state's own edge reads it as `words.text`.
- A piece says what it is about in `about`, a list of names and of entities, each an object that holds `id`. `mentioned(context.actions, thing)` is whether anything said so far is about a thing, so a guard such as `guard: !mentioned(context.actions, "pickup_hours")` keeps a detail from being said twice. `reference(context.actions, entity)` is the words for an entity after what has been said: its `label` until a piece is about it, and its pronoun after, as long as the pronoun is clear. An entity holds `id` and `label` and may hold `pronouns` with `subject`, `object`, `possessive_determiner` and `possessive`, and a third argument picks the form.
- A piece is named by its role, and the roles are ordinary words. Where a shape has a kind of its own under the same name, such as an `answer` action between a customer and an agent, the bare name is the shape's kind and the provider's is written `world.answer`. Any kind of the provider can be written that way.
- A speaker that says a piece the form has no place for, or that stops where the message is unfinished, is an error where the shape compiles, and the error names the two states.

```bts
(visit:fact)
    =|:exclusive|=>[
        -|:control{weight: 3}|->(:given{value: {leads: "request", symptom: "The rear tire is flat again."}}),
        -|:control{weight: 1}|->(:given{value: {leads: "reason", symptom: "The chain skips uphill."}}),
    ];
(wish:sentence {defaults: {subject: "I", person: "first"}})
    -|:control|->(:part{complement: "to book a repair"})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:part{modal: "would", verb: "like"}),
        -|:control{weight: 1}|->(:part{verb: "want"}),
    ];

# the rider says the request and the reason, in the order the visit draws
+(rider:graph
    -|:entry|->(silent:vertex)
        =|:exclusive|=>[
            -|:request{guard: visit.value.leads == "request"} {text: wish.text}|->(asked:vertex),
            -|:reason{guard: visit.value.leads == "reason"} {text: visit.value.symptom}|->(explained:vertex),
        ],
    (asked)-|:reason {text: visit.value.symptom}|->(told:vertex)
        -|:exit|->,
    (explained)-|:request {text: wish.text}|->(told),
)
    -|:emits|->(say);

# the customer opens with that message, as one action of the conversation
+(customer:graph
    -|:entry|->(opening:vertex)
        -|:calls|->(words:composition {text: paragraph(context.actions)}
            (facts:rider),
            (form:message),
        ),
    (opening)-|:ask {content: words.text}|->(waiting:vertex)
        -|:offer|->(done:vertex)
            -|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);
```

Here `ask` and `offer` are actions of the conversation the customer takes part in, declared by the shape, and `user_act` and `agent_act` are the kinds they extend. The pieces inside one message are hidden from that conversation, which sees the finished message as the `content` of `ask`. What the speaker has said is its state, so a piece said once is not said again.

### Who knows what

Where a walk is written says who can read it.

- A walk written as a root statement is read by everything in the shape.
- A walk written inside a composition, beside its components, is a state variable of that conversation, true for all of them. Every component reads it by name, and it takes no part in the exchange. Write the order record, the account or the timetable there, so the tool that looks it up and the person who asks about it read one thing.
- A walk written inside a component graph, beside its states, is a state variable of that component: what a customer remembers or believes, or what an agent has on file. The component reads it by name and no other component can. Two components that each declare a walk of one name draw for themselves.

A belief is about something, so it reads the record it is about. A `fact` whose split gives the record's value on one branch and another value on the other is a belief that is right most of the time. Guard the component's choice on the belief and the record, with `==` on one branch and `!=` on the other. The turn where the two part ways is then drawn with the world, so it is the same turn in data and in a generated agent for one seed.

What a component says is worded beside its belief, as the steps of a `persona` or as a `sentence` declared in the component. A `statement` declared on its own is on no path, so make it a step of one of those.

From outside the composition, read a state variable through the graphs that declare it: `(talk).(order).attributes.id` for the record, and `(talk).(shopper).(recalled).value` for what the customer remembers.

```bts
+(customer:graph
    # the day the customer remembers: most often the delivery day, sometimes the day the order ships
    (recalled:fact)
        =|:exclusive|=>[
            -|:control{weight: 3}|->(:given{value: order.attributes.delivery}),
            -|:control{weight: 1}|->(:given{value: order.attributes.dispatch}),
        ],
    (voice:persona)
        -|:control|->(claim:statement{subject: "the confirmation email", verb: "say", tense: "past", complement: recalled.value}),
    -|:entry|->(opening:vertex)
        -|:ask {content: "I'm checking on my order."}|->(waiting:vertex)
            -|:answer|->(deciding:vertex)
                =|:exclusive|=>[
                    -|:accept{guard: recalled.value == order.attributes.delivery} {content: "That matches what I have."}|->(done:vertex),
                    -|:dispute{guard: recalled.value != order.attributes.delivery} {content: claim.text}|->(done),
                ],
    (done)-|:exit|->,
)
    -|:emits|->(user_act)
    -|:accepts|->(agent_act);

(support)-|:control|->(conversation:task{name: "conversation"} {input: support.input, output: talk.closed})
    -|:calls|->(talk:composition {closed: context.actions[len(context.actions) - 1].content}
        # the order as the shop recorded it, which the assistant's lookup returns
        (order:entity)
            -|:control|->(:given{value: {id: "4417", dispatch: "Tuesday", delivery: "Thursday"}}),
        (shopper:customer),
        (desk:assistant),
    );
```

Here `order` is read by the customer and by the assistant, whose lookup returns `order.attributes`. `recalled` is read by the customer alone, so the assistant learns of it only when the customer disputes the day.

### A complete world

One shape with each piece in place: a series, a fact that sets what a thread is about, two entities that belong together, rules of which one varies, a persona whose way of writing is drawn once for the series, a second persona for the agent's replies, and an agent that reads them all. The customer's first sentence and the agent's first reply are guarded on the same fact, so the reply answers what was asked, and each turn has its own reply.

```bts
(agent:provider);
(braintrust:provider);
(world:provider);

# a thread is one to four traces, one for each message a customer sends
(thread:series{turns: 1, up_to: 4});

# how the customer writes, the same for the whole thread
(tone:fact{per: thread.number})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: "professional"}),
        -|:control{weight: 2}|->(:given{value: "text_message"}),
    ];

# what the thread is about, which the customer and the agent both speak to
(topic:fact{per: thread.number})
    =|:exclusive|=>[
        -|:control{weight: 2}|->(:given{value: "charged_twice"}),
        -|:control{weight: 1}|->(:given{value: "charged_after_canceling"}),
    ];

(plan:entity{per: thread.number})
    =|:exclusive|=>[
        -|:control{weight: 3}|->(:given{value: {name: "Team", interval: "monthly", price: 49}}),
        -|:control{weight: 1}|->(:given{value: {name: "Team", interval: "annual", price: 490}}),
    ];

# the invoice reads the plan it bills
(invoice:entity{per: thread.number})
    -|:control|->(:given{value: {amount: plan.attributes.price}})
    =|:exclusive|=>[
        -|:control{weight: 1}|->(:given{value: {id: "INV-20418", issued: "2026-10-02"}}),
        -|:control{weight: 1}|->(:given{value: {id: "INV-20733", issued: "2026-10-17"}}),
    ];

(billed:hyperedge);
(billed)-|:incidence|-(plan);
(billed)-|:incidence|-(invoice);

# two rules are fixed and the refund window follows the plan
(policies:list{per: thread.number})
    -|:control|->(:policy{subject: "agents", number: "plural", modal: "must", verb: "check", complement: "the invoice first"})
    -|:control|->(refund:sentence)
        -|:control|->(:part{subject: "customers", number: "plural", modal: "can", verb: "request"})
        =|:exclusive|=>[
            -|:control{guard: plan.attributes.interval == "annual"}|->(:part{complement: "a refund within 30 days"}),
            -|:control{guard: plan.attributes.interval == "monthly"}|->(:part{complement: "a refund within 14 days"}),
        ]
    -|:control|->(:policy{subject: "refunds", number: "plural", verb: "return", complement: "to the original card"});

# what the customer says, one sentence for each turn of the thread
(customer:persona{style: tone.value, per: thread.number})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "you", person: "second", verb: "charge", tense: "past"})
        =|:exclusive|=>[
            -|:control{guard: topic.value == "charged_twice"}|->(:part{complement: "me twice this month"}),
            -|:control{guard: topic.value == "charged_after_canceling"}|->(:part{complement: "me after I canceled"}),
        ]
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "the invoice number", verb: "be", complement: invoice.attributes.id})
    -|:control|->(:sentence {defaults: {form: "question", modal: "can"}})
        -|:control|->(:part{subject: "you", person: "second", verb: "refund", complement: "the charge"})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "that", verb: "work", complement: "for me"});

# what the agent replies, one sentence for each turn, on the same topic
(helper:persona{per: thread.number})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "I", person: "first", modal: "can", verb: "look"})
        =|:exclusive|=>[
            -|:control{guard: topic.value == "charged_twice"}|->(:part{complement: "into the second charge"}),
            -|:control{guard: topic.value == "charged_after_canceling"}|->(:part{complement: "into the charge after you canceled"}),
        ]
    -|:control|->(:sentence)
        -|:control|->(:part{
            subject: "I",
            person: "first",
            verb: "find",
            tense: "past",
            complement: format("invoice {} for {} dollars", invoice.attributes.id, invoice.attributes.amount),
        })
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "I", person: "first", modal: "will", verb: "refund", complement: "the charge to the original card"})
    -|:control|->(:sentence)
        -|:control|->(:part{subject: "you", person: "second", verb: "be", complement: "welcome"});

(support:agent {
    input: {message: customer.said[thread.turn], earlier: customer.said[0:thread.turn]},
    output: handle.output,
});
(support)-|:control|->(handle:task{name: "handle_message"} {
    input: support.input,
    output: reply.output.content,
    metadata: {thread_id: thread.id, turn: thread.turn, topic: topic.value},
})
    -|:calls|->(lookup:tool{name: "lookup_invoice"} {
        input: {message: handle.input.message},
        output: {invoice: invoice.attributes, plan: invoice.related.billed[0]},
    })
        -|:control|->(reply:llm{name: "chat_completion"} {
            # the rules, every earlier turn with its reply, and the message of this turn
            input: conversation({system: policies.text, user: customer.said, assistant: helper.said, turn: thread.turn}),
            output: {role: "assistant", content: helper.said[thread.turn]},
        });
```

"#;
