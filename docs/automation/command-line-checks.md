# Checks and outputs from the command line

`pcbcraft-cli check` runs the electrical and design rules checks (ERC and DRC)
on a project, `pcbcraft-cli export` writes the files of a saved output
recipe, and `pcbcraft-cli print-set` writes a saved print set as a PDF. They are
meant for scripts and continuous integration. They run the same
commands as the editor and [MCP](../mcp.md), so the results are the same.

The project can be a `.pc` package or a project folder. It is opened as a
preview, without a lock, and never changed. A folder whose last save was
interrupted is refused: open it once in the editor first.

## Run the checks

```sh
pcbcraft-cli check board.pc
pcbcraft-cli check board.pc --drc --fail-on warning --json report.json
```

| Option | Effect |
| --- | --- |
| `--erc`, `--drc` | Run only that check. Without either option both run |
| `--fail-on error` | Findings fail the check from this severity: `error` (the default), `warning`, or `none` to report without failing |
| `--json FILE` | Write the full report to a new file. `-` writes it to stdout and moves the summary to stderr |

| Exit status | Meaning |
| --- | --- |
| 0 | The checks ran and no finding reaches the `--fail-on` severity |
| 1 | The check could not run or the report could not be written |
| 2 | Wrong arguments |
| 3 | At least one finding reaches the `--fail-on` severity |

ERC findings are errors or warnings; an unconnected pin, for example, is a
warning. Every DRC finding is an error, including one saying that part of the
check could not run. [Waived ERC findings](../schematic/erc-waivers.md) do not
count; the summary says how many there are.

Waivers are saved in the project, in the `erc_waivers` list of `project.json`,
so a pull request that adds one shows it in its diff. Review those lines like
any other design change. To fail on waived findings as well, read `erc.waived`
in the JSON report: it lists every waived finding from the default ERC rules with
its `severity`. Because `pcbcraft-cli check` runs `schematic.run_erc` with
default (non-strict) parameters, it checks `single_pin_net` and the other
default rules, while opt-in `passive_only_net` findings and their waivers are
omitted (`enabled: false`); to audit `passive_only_net` findings or waivers in
automation, run `schematic.run_erc` with `{"strict":true}` through MCP.

Without either option, a project without a board is checked by ERC alone, and
the summary says so. Asking for `--drc` on such a project fails with status 1,
alone or with `--erc`.

The summary prints the first 50 findings of each check, and counts on a line of
its own the ERC findings that the JSON report leaves out too. The JSON report has:

- `format` (`pcbcraft-check/1`), `pcbcraft` (the program's version) and `project`;
- `fail_on`, `failed`, and the total number of `errors` and `warnings`;
- `erc`: the default (non-strict) report `schematic.run_erc` returns (all
  default ERC rules including `single_pin_net`, with `passive_only_net`
  disabled), with its own limits on listed findings, or null when ERC did not
  run;
- `drc`: the report `pcb.check_design` returns, with every finding listed, or
  null when DRC did not run.

## Write a recipe's files

```sh
pcbcraft-cli export board.pc "Fabrication" fabrication.zip
```

Name the recipe by its exact name or by its ID. If the name is unknown or
several recipes share it, the message lists the recipes with their IDs. The ZIP
is the package the editor writes for that recipe. The command exits with 0 when
the file is written and with 1 otherwise. It does not run DRC, so run `check`
first.

## Write a print set's PDF

```sh
pcbcraft-cli print-set board.pc "Review set" review.pdf
```

Name the [print set](../manufacturing/print-sets.md) by its exact name or by its
ID, as for a recipe. The PDF is the document `pcb.export_print_set` returns and
the editor saves, one page per entry, and the same project gives the same bytes.
The command exits with 0 when the file is written and with 1 otherwise; a page
that names a layer the board does not have is refused with the page number and
the layer ID.

None of these commands replaces an existing file. For a project folder, choose a
destination outside that folder.

## Copper zones

Zone fills are never saved in a project, so there is no outdated fill to find.
Each command calculates the fill in memory from the saved zones. If a zone cannot
be filled, DRC reports it as an error, and `export` and `print-set` stop with the
reason when the recipe or a page includes copper.

## GitHub Actions

This workflow checks a board on every pull request and keeps the report. It
needs a release that has the `check` command and reads the project's format.
A project saved with a feature that changed the format, such as voltage rating
rules, needs a release that has that feature: an older one refuses the project
with status 1 rather than ignoring the new settings. Update the release the
workflow installs before you save such a project, and keep a copy saved by the
older release if you may need to go back to it.

```yaml
name: Board checks
on: pull_request
permissions:
  contents: read
jobs:
  checks:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install PCBCraft
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          gh release download --repo tangency-labs/pcbcraft --pattern pcbcraft-linux-x86_64.deb --dir "$RUNNER_TEMP"
          sudo apt-get update
          sudo apt-get install --yes "$RUNNER_TEMP/pcbcraft-linux-x86_64.deb"
      - name: Run ERC and DRC
        run: pcbcraft-cli check board.pc --json "$RUNNER_TEMP/report.json"
      - name: Refuse waived ERC errors
        run: jq -e '[.erc.waived[]? | select(.finding.severity == "error")] | length == 0' "$RUNNER_TEMP/report.json"
      - name: Write the fabrication files
        run: pcbcraft-cli export board.pc "Fabrication" "$RUNNER_TEMP/fabrication.zip"
      - uses: actions/upload-artifact@v4
        if: always()
        with:
          name: board
          path: |
            ${{ runner.temp }}/report.json
            ${{ runner.temp }}/fabrication.zip
```

The check honours waivers saved in the project, so a pull request could add a
waiver for the only error that would otherwise stop the export. The
`Refuse waived ERC errors` step stops the job before the export when any waived
ERC finding is an error, whoever added the waiver. Leave it out if waivers in
pull requests need an approval that your repository already enforces before
this job runs.
