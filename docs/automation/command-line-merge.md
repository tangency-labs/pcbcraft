# Merge two copies of a project

`pcbcraft-cli merge` combines two edited copies of one project, such as two Git branches:

```sh
pcbcraft-cli merge BASE OURS THEIRS OUTPUT [--ours|--theirs]
```

`BASE` is the version both copies started from. Each input is a project folder, the
`project.json` in it, or a `.pc` package. They are read without a lock and never changed. `OUTPUT`
is a new `.pc` package or a new project folder outside every input project folder, since that
project would no longer open with an extra file in it. It may also name the package `OURS`, which is then replaced.

A failed write leaves `OUTPUT` as it was, with one exception below. A new folder is written under a
hidden name beside it and renamed into place when it is complete. On Linux and macOS that rename
refuses an `OUTPUT` that another program created during the merge, even an empty folder; on other
Unix systems, and on filesystems without a no-replace rename, a short window remains in which an
empty folder is replaced. A new package is written beside `OUTPUT` and published without replacing
anything. If the parent folder of a new package or folder cannot be synced after it is in place, the
command exits with status 1 while the output stays at `OUTPUT`, because it may not survive a crash;
check or delete it before running the merge again, which otherwise refuses the existing output. A replaced package is saved as the editor saves it:
under its writer lock, `.<name>.pcbcraft-lock` beside it, and with its permissions. While another
program holds that lock, or when the package changed during the merge, the merge is refused and
can be run again. That check also runs when `THEIRS` changed nothing and the package keeps its bytes.

An ordinary text merge does not work for PCBCraft projects. Two people who each add a part use the
same next object number, so the merged text holds two objects with one number, sometimes without any
text conflict. This command matches objects by their saved numbers, gives colliding new objects of
`THEIRS` free numbers, and updates everything that refers to them.

## What merges

- Objects that only one copy added, changed or deleted, including part-group memberships, matched
  by part and group, and assembly variants. Compact part-group memberships, which number their
  groups by position, merge as a whole.
- Decoupling ties, matched by their capacitor, and the project's default longest distance. Two
  different ties for one capacitor are a conflict.
- Different fields of one part, symbol or footprint: one person changes the value, another moves the
  footprint. A position with its rotation and side counts as one field.
- [Review comments](../review-comments.md), each matched by its ID. Replies that both copies wrote to
  one comment are all kept, in the order of their times, and a comment on a renumbered object of
  `THEIRS` follows it. A comment that one copy deleted stays deleted unless the other copy replied to
  it, resolved it or reopened it, which is a conflict.
- Board updates that both copies accepted. The merged board has then accepted the merged schematic.
  If one copy still has changes waiting in **Update PCB**, accept them there first. Conflicts are
  listed before that check, so both can be settled in one round.

The merged project is opened and checked before it is written. A combination that does not fit
together, such as a wire to a part that the other copy deleted, is refused as a whole. When the
copies were saved in different formats, or the merged records no longer fit the format both used,
the merged project is saved in the lowest format that holds the merged records. That can be later than either copy's, when both added something, or
earlier, when one copy removed what the other's format needs. A library part that one copy stopped
using and the other started to use keeps every pinned file it needs, and the embedded 3D models of
the parts that remain keep their bytes. When one copy switched every model to Link and the other
left model storage alone, the merged project links every model and carries no model bytes. When the
copies between them reset every sheet's Simulation setup, the merged project has none.

Merging does not judge the design. Two tracks added in the same place both stay. Run
[the checks](command-line-checks.md) on the result, and pour the zones again.

## Conflicts

When both copies changed the same thing in different ways, the command lists it and writes nothing:

```
Both copies changed the same things, so nothing was written. Add --ours or --theirs to take that side's version.
  R1 (component-2) changed on both sides: value
```

`--ours` or `--theirs` settles every listed conflict for that side and reports each one. All other
edits of both copies are kept. Two new parts with the same reference are also a conflict; the chosen
side's part keeps it and the other part gets the next free number.

| Exit status | Meaning |
|---|---|
| 0 | Merged and written |
| 1 | An input could not be read, the copies cannot be merged, or the output could not be written |
| 2 | Usage error |
| 3 | Conflicts; nothing written |

The status follows what happened to `OUTPUT`. A merge that completed exits with 0, and one stopped
by conflicts with 3, even when the notes or the list cannot be shown. A merge whose output was put in
place but could not be synced exits with 1 with `OUTPUT` present, as described above.

## Use it from Git

Git can call the command for `.pc` packages. Set the driver once on each computer, with
`pcbcraft-cli` on the `PATH`:

```sh
git config --global merge.pcbcraft.name "PCBCraft project merge"
git config --global merge.pcbcraft.driver "pcbcraft-cli merge %O %A %B %A"
```

and name the files in the repository's `.gitattributes`:

```
*.pc merge=pcbcraft
```

Ignore the lock files, as for any project in Git (see
[native project storage](../formats/native-project-storage.md)), in `.gitignore`:

```
.*.pcbcraft-lock
```

On a conflict Git keeps your version in the working tree and marks the file as unmerged. Write the
three versions to files and choose a side:

```sh
git show :1:board.pc > base.pc
git show :2:board.pc > ours.pc
git show :3:board.pc > theirs.pc
pcbcraft-cli merge base.pc ours.pc theirs.pc merged.pc --ours
```

Then move `merged.pc` over `board.pc` and `git add` it. During a rebase Git swaps the sides: `ours`
is the branch you rebase onto.

Git calls a driver for one file at a time, so it cannot merge a project folder, which is several
files that belong together. Check out the three versions beside each other, with `git worktree add`
for example, and merge the folders into a new one.
