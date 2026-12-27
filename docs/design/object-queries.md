# Object queries

`pcbcraft_engine::query::parse` parses text into an owned syntax tree or a typed
error. Parsing requires no project and does not read or modify documents,
revision, selection or undo. `Session::query_board_objects` evaluates a
supported subset against addressed board copper; neither API is a selection
command.

## Grammar

```text
query       = disjunction EOF
 disjunction = conjunction ( ("or" | "||") conjunction )*
 conjunction = unary ( ("and" | "&&") unary )*
 unary       = ("not" | "!") unary | "(" disjunction ")" | predicate
 predicate   = "true" | "false" | selector text_op string
             | "property" "(" string ")" number_op number
 selector    = "kind" | "layer" | "net" | "net_class"
             | "part_reference" | "part_group" | "footprint"
 text_op     = "=" | "!="
 number_op   = text_op | "<" | "<=" | ">" | ">="
 number      = [sign] digits ["." digits] [("e" | "E") [sign] digits]
 sign        = "+" | "-"
 digits      = ASCII_DIGIT+
 string      = JSON_DOUBLE_QUOTED_STRING
```

Whitespace between tokens is optional, except where needed to separate words or
numbers. Unicode whitespace is accepted outside strings. Keywords and selectors
are lowercase and case-sensitive. Text values require double quotes; JSON escapes,
including surrogate pairs, are decoded. Invalid escapes, lone surrogates and raw
control characters are refused. Empty text is a valid comparison value; a property
identifier must not be empty. String comparison is intended to be exact and
case-sensitive, with no wildcard, regular-expression or implicit substring syntax.

Comparisons form predicates; negation binds before conjunction, then disjunction.
The word and symbol forms have the same precedence. Parentheses override it.
This is PCBCraft syntax, not an implementation of another application's query
language or its operator precedence. For example:

```text
kind = "track" and net != "GND"
not (layer = "F.Cu" or layer = "B.Cu")
part_reference = "R1" or part_group = "Analog"
property("width_nm") >= 254000 and kind = "track"
```

`kind` addresses an object kind, `layer` a layer name, `net` a net name,
`net_class` a net-class name, `part_reference` a placed part instance's reference,
`part_group` a part-group name and `footprint` a footprint definition identifier.
The parser retains their strings without resolving them. A syntactically valid
query need not name an existing kind, layer, part group or property. The board
API resolves supported values against its addressed snapshot, not during parsing.
Selector values are filters, not object addresses. A value that looks like a
UUID or a display id such as `symbol-3` is compared as text, like any other
name; see [Object identity](../formats/object-identity.md#identity-forms).

Numeric properties keep a nonempty identifier and an exact canonical decimal
string. Numbers have an optional sign, at least one integer digit, an optional
nonempty fractional part and an optional signed decimal exponent. Leading zeros
are accepted and normalized. `+002.500` becomes `2.5`, `1e3` becomes `1000`,
and `-0.0` becomes `0`. The shared [quantity normalizer](../formats/quantity-units.md) bounds
input to 128 bytes, exponents to ±48, canonical numbers to 36 total digits and
18 fractional places, with no binary floating-point conversion or rounding.
The canonical leading zero counts as a digit. A numeric literal has no unit
suffix: its meaning is the property's canonical unit, which the evaluator must
resolve from typed metadata, never from a reference or display label. No unit or
property type is inferred during parsing. Numeric availability, unknown values
and dimensional compatibility remain evaluator work.

## Trees, errors and bounds

`Query.expression` contains `Expression { span, kind }`. `span` is a half-open
zero-based UTF-8 byte range into the original text. A grouped expression includes
its parentheses in its outer span; its children keep their own spans. Repeated
AND or OR operators at one level form a flat vector, not a deep binary chain.
Predicates retain typed selectors/comparisons, decoded strings and canonical
numeric text. These Rust types are not a serialized project or plugin format.

On failure, `ParseError` has a `kind`, `offset` and short `message`. Categories
are `UnexpectedToken`, `UnknownField`, `InvalidComparison`, `InvalidString`,
`InvalidNumber` and `LimitExceeded`. The offset is a zero-based **byte** position,
not a Unicode character index. It names the offending token; missing input uses
the input length. A malformed quoted string points to its opening quote, and an
invalid number to its first byte. An empty property identifier points to the
`property` selector. For `net = "電源" and )`, the unexpected `)` is byte 19.
Display text includes the byte position. Failure returns no partial tree.

Bounds apply before or during parsing:

| Resource | Inclusive limit | Refusal position |
| --- | --- | --- |
| Complete UTF-8 input, including whitespace | 16,384 bytes | 0 |
| Non-EOF lexical tokens | 4,096 | Start of token 4,097 |
| Combined expression-grouping parentheses and unary negations | 32 | First excessive opening token |
| Numeric input and precision | Shared quantity bounds above | First byte of number |

Scanning, string decoding and numeric normalization process bounded input. The
lexer keeps only its current token. The tree is bounded by the token count;
flat chains avoid input-length recursion during parsing, cloning and dropping.
Nested boolean groups/negations use the depth bound; the nonrecursive parentheses
around a property identifier do not add a nesting level. No cache, journal, project
snapshot or undo copy is retained by the parser.

## Board copper evaluation

`Session::query_board_objects(BoardTarget, text)` filters straight tracks,
circular copper arcs and through vias on the named project and physical board.
It returns the board address, source revision and matched native object UUIDs
without changing selection, saved bytes, revision or undo. A track or circular
arc occupies one copper layer; a through via matches each copper layer, a blind or
buried one each layer it reaches, and it
appears at most once per result. After parsing and binding, a board with via
teardrops returns `Error::UnsupportedTeardrops`, while unsupported circular
copper or compound pad geometry returns `Error::UnsupportedGeometry`, instead
of partial matches. The result has no paging or order guarantee.
`Matches::is_current` rejects results from another session, an older revision
or a replaced snapshot; a match is not authorization to edit.

Boolean expressions, `kind`, `layer` and `net` are supported. Values are
case-sensitive. Layer names resolve to layer UUIDs. Net names and aliases resolve
to memberships within the addressed snapshot, using accepted connectivity when
present and snapshot electrical connectivity otherwise. Net islands are built
from authored pads, tracks, circular arcs and vias only; completing a zone fill
cannot change the answer. Active explicit via targets outside accepted
memberships also contribute their live names and aliases. Unreferenced pending
nets do not add selectors to an accepted board, and aliases for accepted
memberships come from the baseline. Every declared board-local net name enters
the net catalog on both accepted and baseline-free boards, even when no pad or
copper currently references it; because each board-local net has its own
membership identity, a board-local net name that matches an accepted net name
or alias (or another net identity's name or alias in the catalog) makes that
selector value ambiguous and refuses the query. Unnamed fallback groups do not
synthesize `"Unconnected"`, `"Unresolved net"` or terminal-based fallback
selectors, while authored nets with those names resolve normally. An unassigned,
conflicting or unresolved island has no positive `net =` match; `net !=` is the
boolean complement. Equal display names do not establish identity or
connectivity.

Unknown or ambiguous values and unsupported predicates refuse the entire query,
even in a branch that could not match. Semantic errors report the failing
predicate's starting byte, not the span of an enclosing boolean group or
negation. Parentheses affect the offset only when they directly group that
failing predicate: `(net = "missing")` reports byte 0, whereas
`(true or net = "missing")` reports byte 9 rather than byte 0. Evaluation uses the same parser bounds. Result scanning and matched IDs remain
limited to the addressed board's model-bounded objects, while resolving
baseline-free connectivity, explicit via net intent or baseline-free pad
projections may also read model-bounded schematic objects across the project's
sheets before scanning the board. Only a net predicate requests copper
membership. There is no new saved netlist or query cache. Net class, part and
numeric property selectors remain syntax-only.

## Extension and compatibility boundary

The syntax layer owns no object identity or revision. An evaluator must
resolve against an explicit immutable project/board/sheet snapshot and carry
the source revision in results. Each matched object carries the id that the
[identity inventory](../formats/object-identity.md#current-inventory) lists for its kind
today, and the result names that id's form: a UUID for boards, sheets, sheet
occurrences, nets, net classes, part groups, tracks, vias, zones, board drawing
items, layers and rule sets; a counter display id such as `component-3`,
`symbol-3`, `wire-2` or `footprint-2` for components, symbol units, power ports,
wires, junctions, net labels, ports, sheet symbols and footprint instances; an
owner token for pins and pads; and the authored library, id and revision for
library items. A counter id is meaningful only with its project and source
revision, because separately edited copies of a project can reuse it. If the
identity inventory changes, results follow it. A result position, a display
name or a path is never an identity, and a parsed reference or name is a
selector, not an object ID. Rule-scope resolution, rectangle and
polygon predicates, deterministic paging and other bulk commands remain separate work
(`pcb.set_property` accepts this board copper query directly through its `query` parameter;
see [Set one property on many objects](../automation/headless-mcp.md#set-one-property-on-many-objects)).
The non-exhaustive expression/predicate/selector enums leave room for those
predicates without adding a second parser or changing saved documents.

A plugin or cross-application adapter may reuse parsing as domain computation;
it still needs a versioned host protocol, discovery, target identity, pinned
revision, units and transforms. Parsing alone does not implement a plugin API,
live SolidCraft/Fieldcraft exchange or externally driven parametric updates.
Future outline updates must use reviewed revision-checked engine transactions;
no syntax node may mutate either application's session or native files directly.
No native format, migration, command catalog or lock entry changes here.

## Verification

`query::tests::forty_valid_queries_have_the_listed_trees` compares 40 original
queries with explicit tree forms. `twenty_invalid_queries_have_the_listed_diagnostics`
compares 20 refusals with category, byte offset and reason, including multibyte
text. Additional syntax tests exercise each selector/comparison rule, decimal
edges (including integers beyond 2^53), byte/token/depth boundaries, malformed
Unicode escapes and original-source spans.

Board copper evaluation is tested in `board::query::tests` (hand-filtered track,
native circular arc and via queries, shorted islands, invalid-arc and
invalid-compound-pad refusals, read-only snapshot/history checks, zone-fill
invariance, baseline, baseline-free and board-local net catalogs including
ambiguity refusals, unnamed-group isolation and 1,000-label scale),
`board::clearance::tests::board_net_query_omits_pad_contact_short_with_or_without_assigned_via`
and `board::teardrop::edit::tests::command_adds_eight_reports_two_and_round_trips_intent`.
These tests cover engine syntax and copper evaluation, not UI acceptance.
