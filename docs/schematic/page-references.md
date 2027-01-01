# Page references

On a schematic with several sheets, page references show where a signal
continues: beside each global label, hierarchical label and sheet pin stands the
page, and the zone of that page's frame, of the other places it appears. They
help most on paper, where a net cannot be highlighted.

Select nothing, then choose how many places to list under **Page references →
At labels** in Properties. The choice applies to the whole project and is off in
a new one.

`[2/B3, 5/D1, +4]` means page 2 zone B3, page 5 zone D1 and four more places. A
sheet without frame zones shows only its page number.

- A global label lists the global labels and power symbols of the same name on
  other sheets. Several of them in one zone count as one place.
- A hierarchical label lists its sheet pin, and the sheet pin lists its label.
- Local labels and bus labels never leave their sheet, so they have none.

The text follows the sheets: move a label, reorder the pages or change a frame
and it shows the new place. It is not stored, cannot be edited and connects
nothing. In a [project PDF](../manufacturing/schematic-pdf.md) each place links
to its page. That PDF can order the sheets differently from the Browser; its
references then use the PDF's page numbers.

## Commands

`project.set_page_references` takes `show` and an optional `limit` from 1 to 20,
the most places listed at one label. Without `limit` it keeps the current
number, or starts with 5. It is one undo step.

`project.page_references` lists the labels and pins whose signal appears on
another sheet, also while the references are not shown. Each entry in
`page_references.labels` has its `sheet`, `kind` (`global_label`,
`hierarchical_label` or `sheet_pin`), `endpoint`, `name`, up to `limit` `places`
with `sheet` and `page`, and `more`, the number of further places. A place also
has `zone` when its page has a frame and it lies inside it. An optional `sheet`
keeps that sheet's labels.

## Storage

Showing references adds `page_references` to `project.json`, for example
`"page_references": {"limit": 5}`. This uses `pcbcraft-project/78` unless the
project owns review comments (`pcbcraft-project/79`), stores decoupling settings
(`pcbcraft-project/80`), voltage rating rules (`pcbcraft-project/81`), ERC waivers
(`pcbcraft-project/82`), custom placement columns (`pcbcraft-project/83`), class drill or slot limits
(`pcbcraft-project/84`), matching groups without a board (`pcbcraft-project/85`), current or
temperature-rise targets (`pcbcraft-project/86`), panel recipes (`pcbcraft-project/87`), BOM-only parts (`pcbcraft-project/88`), schematic
routing directives (`pcbcraft-project/89`), embedded STEP bytes retained only by variant substitutions
(`pcbcraft-project/90`) or saved print sets (`pcbcraft-project/91`). In those cases the higher
format stays whether references are on or off. Otherwise, turning references
off restores the earlier format.
See [native project storage](../formats/native-project-storage.md).
