<p align="center">
  <img src="docs/assets/skills-hub-banner.png" alt="Skills Hub Plus Banner" width="100%" />
</p>

# Skills Hub Plus

**v2.13.0** · 2026-12-31 · [Changelog](CHANGELOG.md) · [Usage statistics](#usage-statistics) · [Sync status](#sync-status)

Skills Hub Plus is a Tauri and React desktop app. Manage Skills in one library, choose which tools, bots and accounts receive copies, and check local records to see which Skills actually loaded.

> **📍 Based on an open-source project** — This project derives from **[qufei1993/skills-hub](https://github.com/qufei1993/skills-hub)** (MIT, baseline `v0.9.1`, via [mcncarl/skills-hub](https://github.com/mcncarl/skills-hub)) and evolves independently as **Skills Hub Plus**. Full credit to the upstream author — see [Acknowledgments](#acknowledgments--license). Upstream is actively developed (v1.0.1 as of 2026-10); differences are documented in [What's different](#whats-different-from-upstream) and [Worth adopting](#upstream-features-worth-adopting).
>
> 中文说明: [`docs/README.zh.md`](docs/README.zh.md)

## Architecture & Sync Model

<p align="center">
  <img src="docs/assets/sync-architecture.png" alt="Skills Hub Plus Architecture and Workflow" width="100%" />
</p>

```mermaid
graph LR
    subgraph Peer["One skill: N peer copies"]
        Origin["codex etc.<br/>origin record"]
        Doubao["Doubao ×5 accounts"]
        Work["Doubao Work ×5"]
        More["claude and others"]
    end

    Baseline["Baseline · skill_baselines<br/>per-file fingerprints"]

    Same["All identical<br/>just refresh the check time"]
    One["Only one deviates<br/>push it to every copy, baseline follows"]
    Conflict["Several deviate differently<br/>conflict: write nothing, wait for you"]

    Origin -.-> Baseline
    Doubao -.-> Baseline
    Work -.-> Baseline
    More -.-> Baseline

    Baseline --> Same
    Baseline --> One
    Baseline --> Conflict
```

Since 2.0 there is **no "master skill"**: every skill keeps one baseline fingerprint
(`skill_baselines`), whoever deviates from that baseline is the newest and gets
pushed to the other copies. The central library `skills/` is just one of those
copies and doubles as the backup; the master skill is only a record of *where the
skill was first created* — copies have no rank among themselves.

Sync has exactly three outcomes:

| Outcome | What happens |
| --- | --- |
| All identical | Nothing is written, only the check time moves; the central mirror is refreshed to the same content (backup) |
| Only one deviates | It carries the latest edit → pushed to every copy, baseline follows |
| Several deviate with different content | Treated as a conflict, nothing is written, you pick (the UI marks A / B / C version letters, the tray shows a warning) |

Three safety gates: ① a fingerprint must show up in two consecutive scans before
it is synced; ② generated files, temp files, files > 5 MB and skills over 500
files are skipped; ③ the last 5 fingerprints are kept, so a copy rolled back to
an older version is not spread.

> **Since 2.0.1 sync has exactly one mechanism: a full directory copy.**
> Symlinks (symlink / junction / auto) are gone — a link collapses N peer copies
> into one file, which breaks "whoever edited it is newest", the version letters
> and the baseline comparison. Legacy link modes in the database are read as copy.

## Screenshots

**Usage · Last 30 days** (2.11.1 interface with sample data)

![Thirty-day trend showing 154 successful loads and 60 separate read signals](docs/assets/usage-overview-en.jpg)

The 154 successful loads exclude 60 file reads. Another 11 account requests lack a timestamp or outcome. See [Sources](#usage-statistics) for the breakdown.

<details>
<summary>Other views from earlier versions</summary>


| My Skills (Master Library) | Tools Management (Doubao, Cursor...) | Settings & Preferences |
|:---:|:---:|:---:|
| ![My Skills card view](docs/assets/my-skills-card-view.png) | ![Tools management](docs/assets/tools-management.png) | ![Settings & Preferences](docs/assets/settings-app-preferences.png) |

| Bulk Actions | Explore Online Skills | Scheduled Updates |
|:---:|:---:|:---:|
| ![Bulk actions](docs/assets/my-skills-list-bulk-actions.png) | ![Explore online skills](docs/assets/explore-online-skills.png) | ![Scheduled updates](docs/assets/updates-scheduled-run.png) |

> The timestamp at the bottom-right of each skill card carries a small icon:
> 📄 file-plus means **never touched since install**, ✏️ pencil means **the content has been edited**.
> "3 hours ago" reads very differently in the two cases — freshly installed vs. edited and already
> propagated to every tool. The time comes from the newest fingerprint change in
> `skill_baseline_history`, not `skills.updated_at` (which is only written on install,
> enable/disable and set-as-master, never on content edits).

</details>

## What's different from upstream

Improvements this fork ships on top of the upstream `v0.9.1` baseline:

| # | Improvement | Notes |
|---|---|---|
| 1 | **Peer sync with a per-skill baseline** | Every skill keeps one baseline fingerprint; whichever copy deviates from it is the newest and gets pushed to the other copies. All copies are peers — no master decides. Upstream sync is one-way only. |
| 2 | **Honest tool states** | 🟢 synced (physical copy) / ⚪ not installed — ghost tools removed, honest UI at a glance. |
| 3 | **Portable master library** | The master library lives in `skills/` *next to the app* (not `~/.agents/skills`), making the whole app a ~60 MB self-contained folder you can copy to another PC. See [Migration](#portable-layout--migrating-to-another-pc). |
| 4 | **1-click backup & restore** | Full backup of manifest + SQLite database + skills snapshot; automatic incremental backup before destructive operations; restore to any snapshot. |
| 5 | **Master-library safety guards** | Safe unsync never touches master files; Cline gets an isolated `.cline/skills` target instead of hijacking the central library (`UNSAFE_PATH` crash fixed). |
| 6 | **Fast, freeze-free startup** | Startup adoption and description backfill moved to background workers; redundant SHA256 hashing of existing skills eliminated. |
| 7 | **Cloud CI builds** | Manual GitHub Actions workflow compiles a portable Windows x64 exe in the cloud — no local Rust toolchain, no 14 GB build cache. |
| 8 | **Privacy audit gate** | `npm run check:privacy` scans tracked files, commit emails and credential patterns before every release build. |
| 9 | **Architecture 2.0** | Frontend decomposed into 16 domain hooks (`App.tsx` −60%), backend IPC split into 8 modules, 110 unit tests. |
| 10 | **Trash-only deletion** | Deletions always go through the OS Trash / Recycle Bin; skill-owned icon metadata. |
| 11 | **Skill Shielding & Silent Filter** | Unmanage a skill without breaking tool copies (every copy is a standalone physical folder, so nothing is dereferenced or rewritten); permanently ignore during background scans & onboarding; manage & unignore in Settings. |
| 12 | **Deep Doubao support (both clients)** | Calibrated deep user skill workspaces for Doubao Work (`%LOCALAPPDATA%\DoubaoWork\...\.doubaowork\...`) and the Doubao desktop client (`%LOCALAPPDATA%\Doubao\...\.doubao\...`), plus Qoder CN (`~/.qoder-cn/skills`); redesigned new-tool detection to prevent unwanted bulk skill pushes. |
| 13 | **Software-level shield with per-skill exceptions** | Block an entire tool from discovery, sync and reconciliation, then whitelist individual Skills inside it (entries shaped `tool/skill`) so those keep syncing. Files on disk are never touched, so unblocking restores the exact previous state; shared skill folders only stop being scanned once every tool that owns them is blocked. |
| 14 | **The owner is only an origin record** | `source_ref` keeps the software a skill was first created in, which is what the crown badge shows. It no longer decides who wins — the baseline does — and the central copy is just one peer that doubles as the backup. |
| 15 | **Copy-only sync (2.0.1)** | Symlinks are gone for good: `auto`, `link only` and per-tool modes were removed, leaving a single full-directory copy everywhere. A link would collapse N peer copies into one file and break "whoever edited it is newest", the version letters and the baseline comparison. |
| 16 | **Honest content-change timestamps (2.0.11)** | The card timestamp and the "created / updated" icon read from `skill_baseline_history`, not `skills.updated_at`. The latter is written only by metadata operations (install, enable/disable, set-as-master) and **never moves when content is edited**, so using it renders real edits as install time. Skills with no history fall back to the real file mtime. |
| 17 | **Declared Skill versions (2.0.13)** | Cards and details show the version from `manifest.json` or the `SKILL.md` header. Skills without a declared version display `v0`. |

## Upstream features worth adopting

Upstream has moved to v1.0.1 since our baseline; these are the gaps we track, ordered by value to this fork:

| Feature | Upstream since | Why it matters here |
|---|---|---|
| **Multi-device library sync** (GitHub/GitLab/Gitee repo, 3-way merge) | v0.10.0 | Solves "carry skills across PCs" natively — today we do it by copying the folder. Top candidate. |
| **In-app recycle bin** (30-day recovery, restore files + settings) | v0.10.0 | We only delete to the OS trash; an in-app bin with restore is more discoverable. |
| **Collections: browse & install published skill bundles** | v1.0.0 | One-click install of curated skill sets from the skills.sh catalog. |
| **Batch-update selected skills** (per-skill progress, retry) | v1.0.0 | We bulk-sync but can't re-pull many git/local sources in one pass. |
| **Status & tool filters** in the library | v1.0.1 | Filter by enabled/disabled and by synced tool. |
| **Windows junction `\\?\` canonical-path fix** | v1.0.1 | Upstream bugfix; no longer relevant to us since symlinks are gone. |
| AI skill management + standalone CLI | v0.11.0 | Interesting but heavy; low priority. |
| Linux `.deb` / `.AppImage` installers | v0.11.0 | Out of scope — this fork is Windows-first. |

## Roadmap

From our [competitor research](docs/research-competitors-2026-10.md) (skills-manager, SkillDeck, vercel skills and others):

- **P0** ✅ — health badges + idle-skill detection; `skills.lock` export/import *(shipped 2026-10)*
- **P1** — multi-device library sync (upstream v0.10); explore page on the skills.sh ecosystem
- **P2** — operation history with undo; batch updates & filters (upstream v1.0)
- **P3** — in-app recycle bin

## Features

- **One home, physical copies** — every skill lives in the `skills/` folder next to the app, and each tool folder holds its own physical copy: same content, zero interference.
- **Multi-tool sync** — Claude Code, Codex, Cursor, OpenCode, WorkBuddy, ZCode and 50+ adapters. **Since 2.0.1 sync is a full directory copy and nothing else** (symlinks are gone).
- **Edit anywhere, pushed to the other copies** — every skill keeps one baseline fingerprint; whoever deviates from it is the newest and gets pushed to the other copies. If several copies changed differently it is a conflict, nothing is written and you pick.
- **Shield a skill, or a whole tool** — ignore a single Skill during scanning, or freeze an entire software (scan + sync + reconcile) while whitelisting named exceptions inside it. Nothing is deleted either way.
- **Version letters & conflict review**, **backup & restore**, **scheduled auto-updates**, **cloud builds** — see the sections above.

## Managing bots and accounts

Open **Bots** or **Accounts** from the library. Orca bots and Doubao Work profiles are discovered automatically. For another app, register the app name, a bot or account name and its existing, dedicated local Skills folder. Discovery only binds locations that already contain a Skill. It never installs a newly discovered Skill in an empty location.

- Native Bot folders participate in peer sync. Existing legacy references keep their original policy. Each bot can follow the cross-app shared list, opt out of individual entries or receive separate assignments.
- Accounts receive independent copies through peer sync. A manual registration identifies a directory, not a login. Never reuse one folder for multiple identities.
- Remove assignments and leave shared lists before unregistering. Unregistering keeps the directory. A missing or replaced directory is skipped until its identity can be verified.

The background service scans enabled tools, bots and accounts on startup, when discovery paths change and during periodic audits. Two stable observations are required. Identical public files under the same name share one library record. An existing record must also match its sync baseline. If a name is new and copies disagree, all copies stay local. With an established library version, only matching copies can join. Ignored sources, ambiguous ownership, unverified accounts and explicit withdrawals are respected. Private data stays in its original directory.

**My Skills** lists managed Skills. To find unmanaged copies, open **Add Skills → Local Discovery**. A source icon on a managed Skill flags local copies with the same name.

An orange exclamation mark identifies an unmanaged namesake outside the sync totals. A single local tool copy with a matching app tag in its version (for example, `1.2.3-example.1` for `example`) uses a branch icon. Hover to compare versions or click to see the path. The tag alone does not establish that connections or permissions match.

## Sync status

**Bot management → Bot engine visibility** lists the Skill folders each Orca Bot scans under its current engine's published discovery rules: the Bot folder and project paths, plus shared user folders such as `~/.agents/skills` (Codex and OpenCode) and `~/.claude/skills` (OpenCode and Claude). It flags several copies with one name, Skills visible to one engine only and Skills that need a per-Bot binding but sit in a shared folder. When a Bot's engine differs from the one last reviewed, a notice appears and the check reflects the new engine. The view reads folder names only. Paths Orca passes through its own configuration are not included.

A Skill can declare per-copy private configuration in `skill-private.json` at its root. Keys stay in each copy and are never copied between copies, so one leaked token can be revoked without touching the others. The Skill detail page marks each copy as configured or needing setup and links the setup guide. Only the presence of the declared entries is checked; their contents are not read.

```json
{
  "schemaVersion": 1,
  "requires": { "app": ["local/connections.json"], "bot": [] },
  "setup": { "doc": "SKILL.md", "section": "New Client Token Provisioning" }
}
```

`app` applies to software and account copies, `bot` to Bot copies. Paths are relative, use `/` and cannot leave the Skill folder. Keep the declared files covered by `.skillignore` so sync leaves them in place.
Open **Bot management → Bot runtime bindings** to check assigned native copies. The check compares the Bot ID, folder and current engine with local binding fields. It never runs Skill scripts, tests connections or grants access. A match does not establish which version a session loaded.

**Automatically manage verified older copies** is off by default. On discovery, an existing, unassigned copy must match a saved historical baseline across all public files. Its plain three-part version must be older, the library must match the current baseline and active copies must agree. The app checks twice and saves public files and exclusion rules under `historical-skill-backups/<id>/<skill>` next to the database before updating and linking that location. Private files stay in place. Unknown edits, version suffixes, separate version manifests and explicitly detached targets require review. To recover, turn off the option, pause sync and compare the backup with the affected copy before restoring it.

The dashboard and health bar both count native bot copies, including Skills assigned only to bots. The synced count includes each Skill with at least one healthy target. The broken count tracks individual targets. A Skill with one healthy copy and one broken copy contributes one to each count.

To check which version a bot loaded, filter **Usage** by bot and select the Skill. Sync status describes installed copies. Only an event with version metadata can confirm the recorded version.

## Usage statistics

Open **Usage** under **Manage** to read recent local records. Choose a time range, filter by app, Bot or account, and select a Skill to inspect its history. **Sources** shows coverage and account requests that lack a reliable timestamp or outcome. Refresh reads another bounded batch. The three usage sorts in **My Skills** also request a recent snapshot.

- Orca and OpenCode provide structured Skill tool events. A successful load says nothing about the eventual task result. Versions come from explicit entry metadata. Comparing past loads to today's version can surface legitimate historical differences.
- Successful explicit file reads in Codex, Orca and OpenCode are shown separately. Explicitly marked test events stay out of usage rankings. Unmarked tests may still be present. Doubao and Doubao Work profile requests lacking a verified outcome and time stay outside all dated totals.
- All time covers the local records indexed so far. Each journal source retains up to 12,000 recent events. Missing or inaccessible records leave usage unknown. No Skill is disabled, distributed or deleted based on these counts.

**Sources → Local record coverage** lists the types of evidence observed in the local index. **Merged** counts engine records attributed to Orca. The coverage table spans all dates, bots and accounts for the selected app. Use the table above it for filtered totals.

The index matches host and engine records one to one using the call ID, Skill, time and available bot and session evidence. A name and timestamp alone cannot establish a match. Requests and results from separate account logs must belong to the same profile and session. Matching is conservative, so ambiguous records can remain separate.

![Sources in 2.11.1 with sample data, before the evidence and merged columns were added](docs/assets/usage-sources-en.jpg)

**If the count looks low**, compare **Scanned back to** with **Earliest record**. In the example, the Orca scan reached November 30 and its first matching event was on December 1. Check coverage before retiring a rarely used Skill.

After first use, a low-priority worker fills the last 30 days of available journal history in small batches. It resumes from local cursors on startup and stops at the time boundary, the first available row or the retention limit. History follows journal insertion order, so imported or out-of-order records can fall outside the scan. The Sources tab distinguishes the scan boundary from the oldest matching Skill event. Profile logs use separate file and byte limits. Refresh can request older journal batches.

A separate local SQLite index (`usage-cache-v1.sqlite` in the app data directory) keeps recent event metadata, file fingerprints, hashed identifiers and read progress across restarts. It excludes messages, commands, raw paths and credentials. The worker closes database handles between batches and does not start sessions or invoke models.

## Reading the skill list

Each row reads left to right: name & description → tag / scope badges → **origin
column** → last update → the tool copies → toggles and actions.

### Origin column: master on the left, owner on the right

| Icon | Meaning | Clicking it |
| --- | --- | --- |
| Blue S badge | The **central mirror** (the copy in `skills/`) | Opens the central folder |
| Tool icon with a crown | The **master skill**: the software this skill was first created in | Opens the skill detail |

The crown marks ownership — it only says where the skill was born, **not** that
its content is the newest.

### Version letters A / B / C

The same skill can hold different content in different tools. The app groups the
copies **by content**, then orders the groups by the newest modification time
inside each group, and labels them A, B, C:

- **A (red) = the newest version**: the group edited most recently
- **B / C (grey) = older content versions**
- Copies with identical content get the **same letter** — letters group by content, not by tool
- **The central mirror takes part too**: a B on the master badge means the mirror is stuck on an older version
- A skill with only one version everywhere gets **no letter**

Letters only say which version is newer; they are not a conflict marker. Real
divergence is reported separately as a conflict in the health bar.

### "Master library behind · click to fix"

The orange button next to a skill name means the central mirror is behind the
original. Clicking it:

1. moves the old mirror directory into the **Trash** (recoverable, not deleted)
2. overwrites the mirror with the **original directory** — files the original
   does not have are removed, so the mirror ends up identical to it
3. recomputes the mirror's content hash and refreshes the list and health state

It only touches the central mirror, **never the copies inside any tool**. The
check is strict: content is compared first, so identical content never counts as
behind; a mirror that is newer than the original, or that contains files the
original lacks, is flagged as hand-edited and left alone for you to decide.

### Other badges

- **Crown** — the master skill of that skill (ownership)
- **Small number** — how many of that tool's account folders already have it (green = all, amber = partial)
- **Red exclamation / broken link** — that copy is unhealthy (broken, hand-edited, behind); click it to refresh or inspect

---

## Portable layout & migrating to another PC

The whole app travels in **~60 MB**:

```
skill-hub/            (repo folder, any path works)
├── dist-app/
│   └── skills-hub.exe   ← the app (frontend embedded, self-contained)
├── skills/              ← master library, all skills live here
├── package.json / .git  ← path anchors for auto-locating skills/
├── backup/              ← optional: tags & settings snapshots
├── dev/                 ← optional: build/launch helper scripts
└── release/             ← optional: local archive of downloaded builds
```

On a new machine: copy the folder, double-click `dist-app\skills-hub.exe` — the central library is auto-adopted on first launch, then re-sync your tools with one click. `node_modules/` and `src-tauri/target/` are never needed to *run* the app.

## Build

- **Local checks** — Run `npm run check` for version, privacy, lint, TypeScript, frontend tests and Rust formatting. Keep Rust compilation and tests off the workstation.
- **GitHub Actions** — CI builds the frontend, runs Clippy and Rust tests on Linux, and checks MSVC targets and test compilation on Windows. After CI passes, use **Build Windows (manual)** for the same commit when needed. Download `release-assets-x64` for the portable app, CLI and NSIS installer.

## Documentation

- 中文说明:[`docs/README.zh.md`](docs/README.zh.md)
- Changelog: [`CHANGELOG.md`](CHANGELOG.md) / [`docs/CHANGELOG.zh.md`](docs/CHANGELOG.zh.md)
- UI guidelines: [`docs/UI-DESIGN-GUIDELINES.md`](docs/UI-DESIGN-GUIDELINES.md)

## Acknowledgments & License

- **[qufei1993/skills-hub](https://github.com/qufei1993/skills-hub)** — the original project this fork builds upon. All core sync architecture, tool adapters and UI foundations come from upstream. 🙏
- [mcncarl/skills-hub](https://github.com/mcncarl/skills-hub) — the intermediate fork this code line passed through.

MIT — see [LICENSE](LICENSE). Upstream attribution retained.
