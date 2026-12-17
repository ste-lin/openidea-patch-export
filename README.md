# PatchExport — incremental patch export for Maven projects (OpenIDEA plugin)

English | [中文](README.zh-CN.md)

PatchExport builds an **incremental deployment patch** for a Maven web project, much like
the MyPatcher plugin for IntelliJ IDEA. You pick where the changes come from (uncommitted
changes, one or more commits, a branch, or files selected in the Project view), tick the
files you want, choose a folder layout, and save one zip that contains:

- the compiled `.class` files of the changed Java sources, **including inner and anonymous
  classes** (`Foo$Inner.class`, `Foo$1.class`);
- changed resources (`src/main/resources`, and non-Java files such as MyBatis mapper XML
  under `src/main/java`), taken from `target/classes` so Maven filtering is applied;
- changed web files (`src/main/webapp`, `WebRoot`, `WebContent`).

Like MyPatcher, **compile in the IDE before exporting**: the plugin reads the classes that
are already in `target/classes`. It does not run Maven.

## How to use

The interface follows OpenIDEA's language (English or Chinese).
After each export a notification in the project window shows the file count and path, with a
**Show in Folder** button (Finder on macOS, Explorer on Windows).

Every entry point opens the **PatchExport dialog** in the middle of the screen. Everything is
on one page and every field has a default, so usually you just press **Export…**.

| Entry point | What gets listed |
|---|---|
| **Tools › PatchExport**, the toolbar button, or `⌘⇧A` "PatchExport" | Uncommitted changes (or the latest commit if there are none). The *Source* drop-down offers the last 30 commits. |
| Copy one or more commit hashes in Git Log, then press **`⌘⌥⇧X`** (Windows/Linux: `Ctrl+Alt+Shift+X`) | All files changed by those commits. You can also paste hashes into the dialog's *Commits* box (space, comma or newline separated). |
| Copy file names from Git Log's changed-files list, then press `⌘⌥⇧X` | Files matched by name in the backend project. |
| Right-click a branch in the Git branches menu | Files of the branch's latest commit, or HEAD's changes relative to that branch. |
| **Project view › right-click › PatchExport** | The selected files and folders (folders are expanded). All of them are ticked. |

OpenIDEA's plugin API (1.23) has no context menu for Git Log commits or their changed files
([l0ng-ai/openidea#10646](https://github.com/l0ng-ai/openidea/issues/10646)), so the
clipboard shortcut bridges that gap.

Dialog defaults:

| Field | Default |
|---|---|
| Source / commits | Set by the entry point |
| Files | All ticked (filter, select all / none) |
| Folder layout | Your last choice; `classes` the first time |
| Include `.java` sources | Your last choice; off the first time |

**Export…** opens a save-as dialog with the file name below; you choose where to save it.

## What you get

| Layout | File | Inside |
|---|---|---|
| classes | `classes.zip` | `classes/com/…` |
| WEB-INF | `WEB-INF.zip` | `WEB-INF/classes/com/…` |
| package only | `patch.zip` | `com/…` |

- When web files or `.java` sources are included they cannot live under `classes/`, so the
  whole patch becomes `patch.zip` with `classes/…`, `src/…` and the web files.
- System files (`.DS_Store`, `__MACOSX`, `._*`, `Thumbs.db`) are never included.
- If a `.java` file has no compiled class, the dialog and the completion notice list it, as
  a reminder to compile first.
- Only files that can go into a patch are listed; test code, `pom.xml`, `.git`, `.idea`,
  `target` and similar files are hidden and counted in a note.

Collection rules:

| Changed file | Goes into the patch as |
|---|---|
| `src/main/java/**/X.java` | `X.class` from the module's `target/classes`, plus every inner/anonymous class registered in its class file (followed recursively), under the chosen layout prefix |
| other files under `src/main/java/**` (e.g. mapper XML) | the copy in `target/classes`, under the layout prefix |
| `src/main/resources/**` | the filtered copy in `target/classes` (falls back to the source file), under the layout prefix |
| `src/main/webapp/**`, `WebRoot/**`, `WebContent/**` | relative to the web root, at the patch root (e.g. `WEB-INF/web.xml`, `index.jsp`) |
| anything else | skipped |

The backend project is found automatically: if the opened folder is not itself a Maven
project, the plugin looks (up to two levels deep) for a folder with `pom.xml` and
`src/main/java`, so a parent folder that holds both frontend and backend works. The Git
repository root may be above the project.

## Permissions

| Capability | Risk | Why PatchExport needs it |
|---|---|---|
| `process:git` | High | Runs **read-only** git commands to list changed files and commits: `git diff --name-only`, `git diff-tree`, `git log`, `git ls-files`, `git rev-parse`, `git show-ref`. It never changes the repository, never pushes or fetches, and never uses the network. OpenIDEA's built-in VCS API cannot list a commit's files or untracked files, and returns nothing when the opened folder is not itself a Git repository, so the git executable is needed. |
| `clipboard.read` | Medium | Reads commit hashes or file names you copied from Git Log. It reads the clipboard only when you press the shortcut or the dialog's *Read clipboard* button. |
| `vcs.read` | Low | Gets the branch you right-clicked in the Git branches menu. |
| `project.read` | Low | Finds the Maven project and reads changed sources, resources and compiled classes in `target/classes`. |
| `storage` | Low | Remembers your last folder layout and the "include sources" option. |
| `ide.commands` (optional) | High | Used only by the **Show in Folder** button on the export notification: it runs OpenIDEA's own *Reveal in Finder / Explorer* action on the saved zip. No other IDE action is run. If you don't allow it, exporting works the same and the notification shows the saved path. |

The plugin has no network access and no file-system write permission: the zip is built in
memory and you save it through OpenIDEA's save-as dialog.

## Install

- **Marketplace:** search for *PatchExport* in **Settings › Plugins › Marketplace**.
- **From a package:** download `lin.patch-export-<version>.oiplugin` from
  [Releases](https://github.com/ste-lin/openidea-patch-export/releases), then
  **Settings › Plugins › ⚙ › Install Plugin from Package File…**.

After installing, open **Settings › Plugins › PatchExport › Review Permissions** and allow them.

Requirements: OpenIDEA with plugin API 1.22 or later (OpenIDEA v0.1.60 ships 1.23), and Git
on `PATH`. On Windows install [Git for Windows](https://git-scm.com/download/win); `sh` is
not needed. If Git was installed after you granted `process:git`, clear and re-select
`process:git` in Settings › Plugins › PatchExport, or pick
`C:\Program Files\Git\cmd\git.exe`.

## Build from source

Prerequisite: Rust via rustup (`build` adds the `wasm32-wasip2` target).

```bash
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.60 ide-host --bin openidea-plugin
git clone https://github.com/ste-lin/openidea-patch-export
cd openidea-patch-export
openidea-plugin build        # dist/plugin.wasm, then runs check
openidea-plugin pack         # lin.patch-export-<version>.oiplugin (unsigned)
```

For development, `openidea-plugin link` loads the plugin straight from this folder; run
`build` again after each change. The native end-to-end test runs the export logic against a
local Maven project: `PE_ROOT=/path/to/project cargo test --test native -- --nocapture`.

Source layout: `src/patch.rs` (finding changes and building the patch), `src/classfile.rs`
(inner classes from the class file's `InnerClasses` attribute), `src/zip.rs` (zip writer),
`src/lib.rs` (commands and dialog), `web/` (the dialog page, plain hand-written
HTML/CSS/JS).

## Known limitations

- Deleted classes are not removed from the server; delete them by hand.
- Maven only (no Gradle); test code is not exported.
- When you export an older commit, the classes come from the current build output, not
  from that commit.

## License

[MIT](LICENSE). Release packages are built from this repository; nothing is minified or
obfuscated.
