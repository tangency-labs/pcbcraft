# Document text expressions

Document text supports `~{RESET}` for an overbar, `V^{2}` for a superscript,
and `V_{out}` for a subscript. Groups can nest. The authored string stays in the
native project, so editing and saving retain the expression rather than flattening it.
Canvas text uses the shared font rasterizer; physical board text uses the existing
stroke fonts for Layout, 3D and fabrication output.

`${name}` reads a project parameter using its exact spelling. KiCad project `text_variables` are imported
into that existing parameter list through the same validation as `parameter.set`.
Supported context names include `${PROJECTNAME}`, `${TITLE}`, `${SHEETNAME}`,
`${REVISION}`, `${ISSUE_DATE}`, `${COMPANY}`, `${#}` and `${##}`. The sheet
name and page variables require a sheet. In board text, `${TITLE}`, `${REVISION}`,
`${ISSUE_DATE}` and `${COMPANY}` read the matching project parameters when
available. In placed component fields and footprint text, `${REFERENCE}`, `${VALUE}` and custom component field
names read the addressed component. Power-symbol annotations use the scalar
net-name context, so their displayed values stay consistent with connectivity. `${R1:VALUE}` reads a uniquely matching
component's field. These textual cross-references follow the written designator;
renaming the target does not rewrite other expressions.

The existing `@project.Name`, `@sheet.Title` and `@instance.Page` parameter syntax
continues to work, including nested values and its `@@` escape. Unknown variables,
ambiguous component references, cycles and expressions exceeding lookup or output
budgets remain visible. No expression executes code or reads external files.
KiCad function-like variables and variables outside the supported context are not
implemented. Imported parameter names must fit the native 64-byte ASCII identifier
rule and values its 1,000-byte limit; unsupported entries are reported. A KiCad
variable list with names differing only in case, or a spelling that collides with
a differently cased native standard parameter, is refused rather than merged.
For imported electrical names, only explicitly declared custom project variables
on flat labels without local fields are accepted, and their source-only expansion
must match native resolution. Select the `.kicad_pro` file to supply those values.
Missing variables, system variables, power-symbol variables and hierarchical or
label-field contexts refuse the import rather than guessing electrical identity.
Native-authored expressions retain the literal fallback described below.
Context aliases in ordinary document text use native metadata; KiCad title-block metadata is not transferred
by this change.

Scalar net labels substitute variables before electrical name matching, while
keeping their authored expression for editing and save/reopen. Formatting stays
part of the electrical name: `~{RESET}` and `RESET` remain distinct. A variable
that cannot resolve to a valid nonempty scalar name keeps its authored identity.
Bus vector and group syntax retains its existing importer restrictions. Projects with
scalar electrical names containing the reserved `${` prefix save with
`pcbcraft-project/73`. Older readers
refuse that envelope instead of silently producing literal-name connectivity. The
original files stay untouched on open. Saving an earlier native file containing this
reserved syntax upgrades its envelope; ordinary labels keep the previous write format.

Markup input is bounded to 64 KiB, eight nested groups and 512 runs; expressions
that exceed those limits remain literal. Variable resolution allows at most 256
lookups, eight nested values and 64 KiB of output (or the original input size if
larger). Individual text objects also retain their existing geometry and size limits.
