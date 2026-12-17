## v0.168.0 (2026-12-17)

### Feat

- **agent**: add multi-step tool-call cycle breaker to stop runaway loops (#834)

## v0.167.3 (2026-12-16)

### Fix

- **shell**: bound stdout/stderr pipe drain after command exit to prevent background-child hangs (#832)

## v0.167.2 (2026-12-16)

### Fix

- **surface**: close orphaned pre-restart approvals on resume and dismiss 404 stale approvals in UI (#830)

## v0.167.1 (2026-12-16)

### Fix

- **surface**: pin pending approval banner above composer and allow cancelling approvals while idle (#828)

## v0.167.0 (2026-12-15)

### Feat

- **surface**: add inline review Q&A box with surface context and send-to-chat handoff (#826)

## v0.166.3 (2026-12-15)

### Fix

- **surface-ui**: render inline <br> tags as line breaks in markdown tables and prose (#824)

## v0.166.2 (2026-12-14)

### Fix

- **requests,surface-ui**: allow same-surface follow-ups in peer requests and fix Ctrl/Cmd+Enter interrupt (#822)

## v0.166.1 (2026-12-14)

### Fix

- **dashboard**: keep runs in running state during post-gate review and fix rounds (#820)

## v0.166.0 (2026-12-14)

### Feat

- **surface**: default auto_accept_flags to advisory in Auto mode (#817)

## v0.165.1 (2026-12-14)

### Fix

- **init,dashboard**: support monorepo init/--print template and keep reviewing runs visible (#816)

## v0.165.0 (2026-12-14)

### Feat

- **clean**: auto-expire .wt/archive entries after 3 days (#814)

## v0.164.1 (2026-12-14)

### Fix

- **requests,surface-ui**: rotate request id on publish/land and prevent non-git topbar overlap (#812)

## v0.164.0 (2026-12-14)

### Feat

- **clean**: close stale worktree leaks, prune idle caches, and auto-archive cold metadata (#810)

## v0.163.1 (2026-12-14)

### Perf

- **surface**: eliminate /api/runs merge-cache stampede and cache finished run metadata (#806)

## v0.163.0 (2026-12-14)

### Feat

- **surface-ui**: highlight linked peer surfaces in sidebar and switcher dropdown (#804)

## v0.162.0 (2026-12-13)

### Feat

- **surface**: unblock unattended pipelines with advisory auto-accept, serialized land, and .wt/scratch (#802)

## v0.161.0 (2026-12-13)

### Feat

- **bash**: support background execution with completion notification on surfaces (#800)

## v0.160.0 (2026-12-13)

### Feat

- **direct-edit**: support running edit-finish in the background (#798)

## v0.159.1 (2026-12-13)

### Fix

- **surface-ui**: truncate long run IDs inside running map cards (#796)

## v0.159.0 (2026-12-13)

### Feat

- **clean**: prune gitignored build and venv caches from kept idle worktrees (#794)

## v0.158.0 (2026-12-12)

### Feat

- **land**: run landing check and merge in the background (#792)

## v0.157.4 (2026-12-11)

### Fix

- **surface**: eliminate proxy probe stalls, stuck sends, and 5s poll storms (#788)

## v0.157.3 (2026-12-11)

### Fix

- **sandbox**: clean up private blyte-<pid> temp directories (#786)

## v0.157.2 (2026-12-11)

### Fix

- **status**: ignore stale open edit markers with missing worktrees (#787)

## v0.157.1 (2026-12-11)

### Perf

- **requests**: cache StartIndex by .wt directory mtime (#784)

## v0.157.0 (2026-12-11)

### Feat

- **status**: add single-call workspace snapshot when id is omitted (#782)

## v0.156.3 (2026-12-11)

### Fix

- **combine**: handle same-request follow-ups based on blyte/<request> (#780)

## v0.156.2 (2026-12-11)

### Fix

- **surface**: persist surface auth token in localStorage for seamless browser tab restore (#778)

## v0.156.1 (2026-12-11)

### Fix

- **surface**: remove manual Push/Open PR buttons from Inspector and prevent narrow top-bar overlap (#776)

## v0.156.0 (2026-12-11)

### Feat

- **surface,config**: replace boolean YOLO with Ask, Trusted, and Auto permission modes (#774)

## v0.155.0 (2026-12-10)

### Feat

- **surface**: migrate pre-git-init surface directory into .wt/surfaces on resume and reload (#765)

### Fix

- **surface**: refresh Runs panel immediately when blyte, publish, or land tool finishes (#766)

## v0.154.0 (2026-12-10)

### Feat

- **surface,config**: resolve gh account from origin owner via [surface.gh_users] (#764)

## v0.153.0 (2026-12-10)

### Feat

- **surface,config**: coalesce burst ! shell follow-ups and support per-repo [surface] gh_user (#761)

## v0.152.3 (2026-12-10)

### Fix

- **dashboard**: treat alive dispatch_pid as running during review and fix rounds (#759)

## v0.152.2 (2026-12-10)

### Fix

- **surface**: deduplicate repeating combine errors and collapse duplicate error boxes (#758)

## v0.152.1 (2026-12-10)

### Fix

- **surface**: scope shell history per surface and keep Skipped busy out of red header error (#755)

## v0.152.0 (2026-12-10)

### Feat

- **surface**: make approval command scripts scrollable by default with Expand/Collapse toggle (#752)

## v0.151.1 (2026-12-10)

### Fix

- **surface**: preserve live YOLO toggle state across surface reloads (#751)

## v0.151.0 (2026-12-10)

### Feat

- **surface**: add per-surface rolling Summary tab, update_summary tool, and summary API (#749)

## v0.150.2 (2026-12-10)

### Fix

- **publish**: retry transient ETXTBSY when spawning gh on Linux (#747)

## v0.150.1 (2026-12-10)

### Fix

- **surface**: isolate composer drafts per surface across 0 ms in-place switches (#745)

## v0.150.0 (2026-12-10)

### Feat

- **surface**: add Edit button on queued cards and prioritize human messages over peer tells (#741)

## v0.149.1 (2026-12-10)

### Fix

- **surface**: parse indented fenced code blocks inside lists with Run ! and Copy actions (#739)

## v0.149.0 (2026-12-10)

### Feat

- **clean,cli,surface**: add low-disk cache auto-prune guard, blyte issues CLI, and live Changes badge (#736)

## v0.148.1 (2026-12-10)

### Fix

- **agent**: emit budget resource signals only on unattended implementer and research runs (#734)

## v0.148.0 (2026-12-10)

### Feat

- **surface**: add quick × close button with two-click confirm to workspace rail surface rows (#732)

## v0.147.0 (2026-12-10)

### Feat

- **agent,cli,prompt**: surface configured budget signals, add report_issue tool, unhobble prompts, and default comments to review (#729)

## v0.146.1 (2026-12-10)

### Fix

- **surface**: prevent folder completion rows from shrinking vertically in scrollable flex list (#728)

## v0.146.0 (2026-12-10)

### Feat

- **surface**: add Background (Ctrl+B) and Kill controls for long-running ! shell commands (#726)

## v0.145.0 (2026-12-09)

### Feat

- **plan**: add programmatic wave-by-wave parallel execution with blyte plan --run (#723)

## v0.144.0 (2026-12-09)

### Feat

- **surface**: add composer / slash commands, Inspector Changes diff tab, and inline rail new-surface form (#720)

## v0.143.0 (2026-12-09)

### Feat

- **prompt**: bias surfaces to start clear work immediately and dispatch independent tasks in parallel by default (#719)

## v0.142.0 (2026-12-09)

### Feat

- **surface**: add shell-style Tab folder completion and spellcheck-free path input (#717)

## v0.141.0 (2026-12-09)

### Feat

- **surface,browser**: add composer @ file autocomplete, rail + button, branch pill, and browser upload/select/hover (#714)

## v0.140.0 (2026-12-09)

### Feat

- **surface**: confirm and create missing folders from Start in folder (#712)

## v0.139.0 (2026-12-09)

### Feat

- **browser,surface,docs**: add browser wait action, inline screenshot previews, and sync v0.138 docs (#710)

## v0.138.1 (2026-12-09)

### Perf

- **surface**: enable zero-reload single-tab surface switching via same-origin proxy (#708)

## v0.138.0 (2026-12-09)

### Feat

- **surface,browser**: add same-origin surface proxy, Cmd+K resume stopped surfaces, and browser tabs/network actions (#706)

## v0.137.1 (2026-12-09)

### Fix

- **surface**: switch surfaces with [ / ] and Ctrl+Shift+Up/Down and collapse repeated restart pills (#704)

## v0.137.0 (2026-12-09)

### Feat

- **surface**: add multi-surface keyboard shortcuts and shortcuts cheat-sheet modal (#702)

## v0.136.2 (2026-12-09)

### Perf

- **surface**: paginate initial transcript with tail/before and serve immutable gzipped static assets (#700)

## v0.136.1 (2026-12-08)

### Fix

- **surface**: preserve workspace rail and inspector state across cross-port surface switches (#698)

## v0.136.0 (2026-12-08)

### Feat

- **surface**: add Cancel button on queued cards, live YOLO prompt awareness, and inline ! shell output (#694)

## v0.135.0 (2026-12-08)

### Feat

- **surface**: declutter top bar, add workspace rail, jump-to-latest pill, notice action chips, and collapsible shell outputs (#691)

## v0.134.0 (2026-12-08)

### Feat

- **surface**: add backend support to cancel queued messages and shell commands (#690)

## v0.133.0 (2026-12-08)

### Feat

- **browser**: use persistent locked XDG browser profile with ephemeral fallback (#688)

## v0.132.0 (2026-12-08)

### Feat

- **browser**: bring visible Chrome to front and add animated cursor, ripple, and live status pill (#686)

## v0.131.2 (2026-12-08)

### Fix

- **browser**: read exact Content-Length from Chrome DevTools HTTP keep-alive responses (#683)

## v0.131.1 (2026-12-08)

### Fix

- **surface**: select and copy full link or inline code on double-click (#682)

## v0.131.0 (2026-12-08)

### Feat

- **surface,browser**: wire built-in CDP browser tool with working overlay and Integrations toggle (#680)

## v0.130.0 (2026-12-08)

### Feat

- **provider,agent,browser**: add multimodal tool-result images and pure-Rust CDP browser engine (#678)

## v0.129.0 (2026-12-08)

### Feat

- **surface**: preserve unread reply notifications and away badge across reloads (#675)

## v0.128.1 (2026-12-08)

### Fix

- **cli**: handle APFS case-only start file id mismatches and prevent case-colliding run ids (#673)

## v0.128.0 (2026-12-08)

### Feat

- **surface,tell**: allow tell to auto-start a detached surface in a target folder (#671)

## v0.127.0 (2026-12-08)

### Feat

- **surface**: render live linkified reauth_output in provider health banner (#669)

## v0.126.0 (2026-12-07)

### Feat

- **blyte**: add land setup/timeout, live auth streaming, provider StreamTiming/pricing, responsive UI, and FolderLock Drop unlock (#667)

## v0.125.1 (2026-12-07)

### Fix

- **blyte**: harden agent core, providers, CLI/MCP locks, and web surface SSE/UI lifecycles (#665)

## v0.125.0 (2026-12-07)

### Feat

- **publish,surface,docs**: clean up superseded PR worktrees, persist ! shell history in Cmd+K, and update roadmap (#663)

## v0.124.0 (2026-12-07)

### Feat

- **surface,requests**: stream live ! shell output over SSE and silence duplicate publish notices (#660)

## v0.123.1 (2026-12-07)

### Fix

- **agent**: abort in-flight provider calls and retry sleeps immediately on turn cancel (#659)

## v0.123.0 (2026-12-07)

### Feat

- **blyte**: unhobble agent/provider/mcp/web caps, combine stacked bases, and add away-only notifications (#657)

## v0.122.0 (2026-12-07)

### Feat

- **land**: default land_check to scripts/land.sh or gh pr checks when unset (#653)

## v0.121.3 (2026-12-07)

### Fix

- **agent,mcp**: remove per-line tool clipping under 60 KB and sync user MCP across surfaces (#651)

## v0.121.2 (2026-12-07)

### Fix

- **surface**: preserve !! quiet prefix when clicking Run ! on code blocks (#649)

## v0.121.1 (2026-12-07)

### Perf

- **agent,cli,docs**: raise default fold budget to 200k and publish 54/54 ablation benchmarks (#646)

## v0.121.0 (2026-12-07)

### Feat

- **surface**: highlight review diffs and render markdown in review details (#645)

## v0.120.2 (2026-12-06)

### Fix

- **surface**: use defined :root CSS tokens in welcome tour spotlight and popover styles (#640)

## v0.120.1 (2026-12-06)

### Fix

- **surface**: add fixed-position spotlight ring and dim backdrop for welcome tour (#637)

## v0.120.0 (2026-12-06)

### Feat

- **surface**: add interactive Welcome to blyte guided UI tour (#635)

## v0.119.0 (2026-12-06)

### Feat

- **surface**: cancel active model turn or ! shell command with Escape (#633)

## v0.118.0 (2026-12-06)

### Feat

- **publish**: combine ready requests on demand before publishing (#631)

## v0.117.0 (2026-12-06)

### Feat

- **cli**: explain publish waiting state, hint comments modes, and auto-detect land_check in init (#626)

## v0.116.0 (2026-12-06)

### Feat

- **dispatch**: make max_seconds and max_turns opt-in (unlimited by default) (#623)

## v0.115.0 (2026-12-06)

### Feat

- **config**: add layered user config, optional repo blyte.toml, and --config/BLYTE_CONFIG override (#621)

## v0.114.0 (2026-12-06)

### Feat

- **surface,publish**: live-reload AGENTS.md, update open PRs on publish, add Reload all button and in-chat search (#619)

## v0.113.0 (2026-12-06)

### Feat

- **surface,cli**: surface pending reviews with top-bar badge and remove dead Rust and UI code (#617)

## v0.112.0 (2026-12-06)

### Feat

- **surface,publish,cargo**: queue ! shell commands with !! quiet mode, validate PR titles, and silence Cargo warnings (#615)

## v0.111.0 (2026-12-06)

### Feat

- **surface**: add opt-in YOLO mode (--yolo, config, and live UI toggle) with sealed gates and tell isolation (#613)

## v0.110.2 (2026-12-06)

### Refactor

- **surface**: show descriptive run titles and drop zero counts on Runs group cards (#611)

## v0.110.1 (2026-12-05)

### Refactor

- **surface**: replace obsolete wip/waiting top-bar gauges with conditional running pill (#607)

## v0.110.0 (2026-12-05)

### Feat

- **surface,config**: allow omitting built-in default process prompt via include_default_process = false (#603)

## v0.109.3 (2026-12-05)

### Refactor

- **review,edit**: trust clean model review on unjudged fallback regex hits and allow 3-file direct edits (#602)

## v0.109.2 (2026-12-05)

### Fix

- **tests**: gate macOS-only Profile import in test_build_politeness_sandbox (#600)

## v0.109.1 (2026-12-05)

### Fix

- **sandbox**: gate ssh_auth_sock_relative with #[cfg(target_os = "macos")] for Linux builds (#598)

## v0.109.0 (2026-12-05)

### Feat

- **surface**: support stopping any surface, auto-redirect on stop, and one-click Reload all stale (#596)

## v0.108.0 (2026-12-05)

### Feat

- **surface,web**: add built-in web_fetch and web_search tools with SSRF protection and Integrations toggle (#594)

## v0.107.1 (2026-12-05)

### Fix

- **sandbox**: remove unused mut on Linux in HostContext::capture (#592)

## v0.107.0 (2026-12-05)

### Feat

- **surface,docs**: wire custom [[surface.auth_checks]] into health banner and document blyte rebuild (#590)

## v0.106.0 (2026-12-05)

### Feat

- **surface,cli,auth**: modularize surface UI with turn timestamps, add custom auth checks, fast combine, PR auto-close, and blyte rebuild (#587)

## v0.105.1 (2026-12-05)

### Fix

- **fallback-check**: iterate char_indices instead of byte indices in JS/Python matchers (#585)

## v0.105.0 (2026-12-05)

### Feat

- **surface,mcp**: add Cmd+K command palette and one-click Always allow on MCP approval cards (#583)

## v0.104.0 (2026-12-05)

### Feat

- **surface**: add live run log drawer, context cache/TTFT telemetry, and click-only map changes view (#580)

## v0.103.0 (2026-12-05)

### Feat

- **cli,mcp,tests**: retry model-review blips, prune base-check cache, add per-tool MCP approvals, and group env tests (#579)

## v0.102.0 (2026-12-05)

### Feat

- **surface**: check dispatch provider health and add one-click provider re-authentication (#577)

## v0.101.0 (2026-12-05)

### Feat

- **provider,redact,surface**: stream Anthropic/OpenAI, redact encoded/opaque secrets, instant review clearing, and auth health banner (#575)

## v0.100.2 (2026-12-05)

### Perf

- **provider,scripts**: cache Vertex conversation prefix and narrowly route docs/UI tests (#572)

## v0.100.1 (2026-12-05)

### Fix

- **dispatch**: fast-fail before worktree creation when provider auth is expired (#571)

## v0.100.0 (2026-12-05)

### Feat

- **surface**: render live streamed assistant text deltas from SSE in web chat (#569)

## v0.99.0 (2026-12-05)

### Feat

- **surface,agent**: add UX-3/4 web UI controls and live SSE assistant text streaming backend (#567)

## v0.98.0 (2026-12-05)

### Feat

- **provider,surface**: add Vertex explicit context caching and UX-3/4 surface backend (#565)

## v0.97.6 (2026-12-04)

### Perf

- **chat,provider,agent**: cut per-message overhead, disable unused includeThoughts, cache fold digests, and refresh ADC tokens in background (#563)

## v0.97.5 (2026-12-04)

### Perf

- **tests**: consolidate blyte-cli integration tests into grouped crates (#561)

## v0.97.4 (2026-12-04)

### Fix

- **clean,dispatch**: block test-binary clean fork bomb and skip .wt/sccache in non-git folders (#559)

## v0.97.3 (2026-12-04)

### Perf

- **tests**: consolidate blyte-provider and blyte-agent integration tests into grouped crates (#557)

## v0.97.2 (2026-12-04)

### Perf

- **build,dispatch**: run background builds at nice priority with bounded CARGO_BUILD_JOBS and repo-local sccache (#555)

## v0.97.1 (2026-12-04)

### Perf

- **build,land,dispatch**: disable test debuginfo, add LPT test scheduling, skip redundant land/base checks, and bound gate slots (#553)

## v0.97.0 (2026-12-03)

### Feat

- **surface,clean**: fix bookkeeping, auto-clean completed worktrees, and simplify review/requests (#551)

## v0.96.0 (2026-12-03)

### Feat

- **provider**: add non-LLM gcloud/provider auth health check and balance test-parallel threads (#549)

## v0.95.0 (2026-12-03)

### Feat

- **dashboard**: improve review card titles and expose model, gate attempts, and diffstat (#547)

## v0.94.0 (2026-12-03)

### Feat

- **surface,rules**: standardise AGENTS.md, trim prompts, and ship UX-1 chat polish (#545)

## v0.93.3 (2026-12-03)

### Perf

- **surface,cli**: optimize web UI, polling, and worktree/combine orchestration (#543)

## v0.93.2 (2026-12-03)

### Perf

- **mcp**: cache redactors and tool stats, fix lock hygiene, and parallelize HTTP RPCs (#541)

## v0.93.1 (2026-12-03)

### Perf

- **agent,provider**: parallelize read-only tools, preserve pooling, and fix prompt caching (#539)

## v0.93.0 (2026-12-02)

### Feat

- **surface**: force-send composer message with Ctrl+Enter to interrupt busy turn (#536)

## v0.92.0 (2026-12-02)

### Feat

- **surface**: show most recent activity at the top of the activity feed (#533)

## v0.91.1 (2026-12-02)

### Fix

- **surface**: close report immediately when clicking mark as read (#531)

## v0.91.0 (2026-12-02)

### Feat

- **surface**: navigate past composer messages with Up and Down arrows (#529)

## v0.90.2 (2026-12-02)

### Fix

- **gemini**: send tool schemas as parametersJsonSchema (#509)
- **land**: delete the checkout's own branch after merging (#525)

## v0.90.1 (2026-12-02)

### Fix

- **mcp**: drop additionalProperties from the mcp_load_tools schema (#526)

## v0.90.0 (2026-12-02)

### Feat

- **surface**: add ! bash mode for direct shell commands in composer (#523)

## v0.89.0 (2026-12-02)

### Feat

- **surface**: model-call timing, cache figures and context-size ring (#519)

## v0.88.2 (2026-12-02)

### Perf

- **mcp**: defer large MCP tool schemas behind on-demand mcp_load_tools (#520)

## v0.88.1 (2026-12-02)

### Perf

- **land**: reuse shared CARGO_TARGET_DIR and speed up parallel test runner (#516)

## v0.88.0 (2026-12-02)

### Feat

- **surface**: render clickable links for bare URLs and markdown links (#512)

## v0.87.0 (2026-12-02)

### Feat

- **mcp**: support pre-registered OAuth clients and fix MCP tool execution consistency (#510)

## v0.86.1 (2026-12-01)

### Fix

- **dispatch**: report a refused dispatch instead of the earlier run (#507)
- **surface**: load pre-0.84 surface records and skip unreadable ones (#506)

## v0.86.0 (2026-12-01)

### Feat

- **mcp**: add MCP client, OAuth 2.1, surface tool integration, and Integrations panel (#504)

## v0.85.0 (2026-11-30)

### Feat

- **surface**: detach surfaces by default with pre-launch picker and blyte stop (#501)

## v0.84.0 (2026-11-30)

### Feat

- **surface**: track running blyte version and support graceful live reload (#499)

## v0.83.1 (2026-11-30)

### Fix

- **surface**: show redone and landed request states and keep ordered list numbering across nested bullets (#497)

## v0.83.0 (2026-11-30)

### Feat

- redact high-confidence unknown secrets, auto-copy chat selections, and update roadmap (#495)

## v0.82.0 (2026-11-30)

### Feat

- a blocked run tells the conversation model why, and the process says how to prepare the environment (#492)

## v0.81.2 (2026-11-30)

### Fix

- the surface page shows the blyte symbol in its tab (#490)

## v0.81.1 (2026-11-30)

### Fix

- the conversation model names work by what it did, not by commit hash (#488)

## v0.81.0 (2026-11-29)

### Feat

- a usage page across every surface on the machine (#484)

## v0.80.0 (2026-11-29)

### Feat

- the top bar names the other surfaces waiting on you (#483)

## v0.79.0 (2026-11-29)

### Feat

- blyte --terminal is a full surface with the terminal as its front end (#481)

## v0.78.3 (2026-11-29)

### Fix

- surface listings report unreadable records and working runs, blyte plan matches worktree plan paths, and the surface tests ignore ambient model keys (#478)

## v0.78.2 (2026-11-29)

### Fix

- the landing check runs without blyte's keys and keeps its full output; the activity summary keeps its height (#476)

## v0.78.1 (2026-11-29)

### Fix

- one unreadable surface record no longer hides the other surfaces (#475)

## v0.78.0 (2026-11-29)

### Feat

- land tool for a surface, publish in-flight guard, and redaction of every request to a model (#471)

## v0.77.1 (2026-11-29)

### Fix

- a run in its review round is running, not dead (#472)

## v0.77.0 (2026-11-28)

### Feat

- **surface**: publish opens the pull request without asking unless blyte.toml says ask (#469)

## v0.76.0 (2026-11-28)

### Feat

- surface wake-ups, plan from the base branch, update checksum, and known secrets redacted (#467)

## v0.75.0 (2026-11-28)

### Feat

- a Linux home under /var or /opt, blyte update without the GitHub CLI, and a plan heading fix (#464)

## v0.74.1 (2026-11-28)

### Fix

- **sandbox**: on Linux a run's shell is not granted folders that hold credentials (#462)

## v0.74.0 (2026-11-28)

### Feat

- **surface**: waiting on you, start in another folder, and an app window (#458)

## v0.73.2 (2026-11-28)

### Fix

- **sandbox**: a run's shell cannot write to folders of programs on PATH or to tool configuration (#457)

## v0.73.1 (2026-11-28)

### Fix

- **tests**: tests wait on conditions, not short time limits (#456)

## v0.73.0 (2026-11-27)

### Feat

- **surface**: a resumed surface's model remembers the conversation (#454)

## v0.72.1 (2026-11-27)

### Fix

- **surface**: a starting surface is not listed until its session has started (#452)

## v0.72.0 (2026-11-27)

### Feat

- **surface**: a multi-line chat box that sends on Return and grows as you type (#450)

## v0.71.0 (2026-11-27)

### Feat

- dispatch, review and undo runs in a folder that is not a git repository (#448)

## v0.70.0 (2026-11-27)

### Feat

- **surface**: switch between running surfaces from the name in the header (#446)

## v0.69.0 (2026-11-27)

### Feat

- drop or paste images, files and long text into the surface (#444)

## v0.68.3 (2026-11-27)

### Fix

- review of a research run, a quieter surface, reply times and an Activity tab (#442)

## v0.68.2 (2026-11-27)

### Refactor

- remove dead code (#440)

## v0.68.1 (2026-11-26)

### Fix

- the first commit in a new repository is empty, and the Linux test run passes (#437)

## v0.68.0 (2026-11-26)

### Feat

- a surface starts in a folder that is not a git repository (#435)

## v0.67.0 (2026-11-26)

### Feat

- a surface can ask to publish with the user's approval, and three gaps from the self-hosting trial are closed (#433)

## v0.66.1 (2026-11-26)

### Fix

- a reused run id no longer inherits the earlier run's verdict (#431)

## v0.66.0 (2026-11-25)

### Feat

- surfaces message each other with tell, behind a credential that can only deliver a message (#429)

## v0.65.0 (2026-11-25)

### Feat

- a machine-wide list of running surfaces, blyte surfaces and blyte open (#427)

## v0.64.0 (2026-11-25)

### Feat

- every blyte start is its own surface, and each surface owns its runs (#425)

## v0.63.2 (2026-11-25)

### Fix

- merged runs without a verdict count as merged in plan views; unreadable run files are errors (#422)

## v0.63.1 (2026-11-25)

### Fix

- models cannot reach the surface token, API key file or ssh agent; Review count, combine output and silent failures (#420)

## v0.63.0 (2026-11-25)

### Feat

- rename the orchestrator to the conversation model (#418)

## v0.62.0 (2026-11-24)

### Feat

- surface without a terminal, review concerns in the fix round, Review count fixes, internal commands out of the help (#416)

## v0.61.0 (2026-11-24)

### Feat

- **surface**: combine when a run finishes, mark gaps in saved entries, show why a check failed (#414)

## v0.60.0 (2026-11-24)

### Feat

- direct edits for small changes, safety fixes, per-session cost (#412)

## v0.59.1 (2026-11-24)

### Perf

- fewer processes in clean, combine and shell commands; run test files side by side (#410)

## v0.59.0 (2026-11-23)

### Feat

- **surface**: direct edits for small changes, gated and recorded as a run (#406)
- **check**: test only the crates a change affects; make the five slowest test files fast (#407)

## v0.58.1 (2026-11-23)

### Fix

- fallbacks are judged and sent back once, and the conversation model cannot write around the check (#404)

## v0.58.0 (2026-11-22)

### Feat

- **surface**: a request for work is one run by default, and no model waits for it (#402)

## v0.57.0 (2026-11-22)

### Feat

- **surface**: thin orchestrator: blyte combines a request's runs; the user pushes and opens the pull request (#400)

## v0.56.0 (2026-11-21)

### Feat

- **surface**: groundwork for a thin orchestrator: lean tasks, a secret on every POST, approval, request ids, publish functions, fresh review (#398)

## v0.55.0 (2026-11-21)

### Feat

- **orchestrator**: sandbox the orchestrator's shell; leave it only with the user's approval (#382)

## v0.54.0 (2026-11-21)

### Feat

- **cost**: write each turn to the usage ledger as it ends (#378)

## v0.53.0 (2026-11-21)

### Feat

- **surface**: bare blyte starts a live surface (#377)

## v0.52.0 (2026-11-21)

### Feat

- **orchestrate**: facts built in, the process from a file the user can replace (#379)

## v0.51.1 (2026-11-21)

### Fix

- **provider**: bound every Gemini and Vertex call by an idle limit and a whole-call cap (#376)

## v0.51.0 (2026-11-21)

### Feat

- **mock**: research items, faster replay and cards that fit their content (#375)

## v0.50.0 (2026-11-20)

### Feat

- **mock**: system and data map trial, with a guide to the surface (#372)

## v0.49.0 (2026-11-20)

### Feat

- **mock**: blyte mock replays real runs through the V1 surface (#371)

## v0.48.1 (2026-11-20)

### Fix

- **review**: three environment-guard defects left in main (#368)

## v0.48.0 (2026-11-19)

### Feat

- **skill**: recommend gemini-4-neon, and price Hydrogen, Neon and Carbon (#365)

## v0.47.0 (2026-11-19)

### Feat

- **dispatch**: the gate fails on comments a run adds, and review flags them (#364)

## v0.46.0 (2026-11-19)

### Feat

- **dispatch**: stop as blocked when the gate cannot run, and flag borrowed environments (#362)

## v0.45.0 (2026-11-19)

### Feat

- **research**: review works without the worktree; the start record lists missing brief sections (#360)

## v0.44.0 (2026-11-18)

### Feat

- **research**: blyte advises on the question's brief and flags broad runs (#358)

## v0.43.2 (2026-11-18)

### Fix

- **research**: the main loop leaves time for the claim check (#356)

## v0.43.1 (2026-11-18)

### Fix

- **research**: the path check sees adjacent paths and accepts "add" for a new file (#351)

## v0.43.0 (2026-11-18)

### Feat

- **review**: save each review's check flags to .wt/<id>.checks.json (#352)

## v0.42.0 (2026-11-18)

### Feat

- **dispatch**: start record first, unverified reports marked, fallback check in review (#344)

## v0.41.0 (2026-11-18)

### Feat

- **research**: wrap-up closes other tools; reports may not name unseen files or change numbers (#343)

## v0.40.0 (2026-11-18)

### Feat

- **research**: reports state what was read, and may not cite unseen commit ids (#334)
- **research**: reports quote code by reference and blyte pastes the lines (#332)

## v0.39.0 (2026-11-18)

### Feat

- **agent**: record first-data time and longest silence of every model call (#330)

## v0.38.4 (2026-11-18)

### Fix

- **clean**: never remove a run whose start record appeared or was half-written during clean (#333)

## v0.38.3 (2026-11-18)

### Fix

- **cli**: satisfy clippy 1.100's needless_bool lint in the host-command check (#335)

## v0.38.2 (2026-11-05)

### Fix

- **agent**: research runs write a report instead of stopping on a read loop (#328)

## v0.38.1 (2026-11-04)

### Fix

- one home for worktrees, and clean removes merged session worktrees (#326)

## v0.38.0 (2026-11-04)

### Feat

- **skill**: install sets Claude Code's auto-compact window to 200k (#324)

### Fix

- **statusline**: show the real auto-compact window, not an assumed 200k (#323)

## v0.37.7 (2026-11-03)

### Fix

- **clean**: remove finished research runs and forget missing repositories (#321)

## v0.37.6 (2026-11-03)

### Fix

- **sandbox**: let tests read .env files they create in temp folders (#319)

## v0.37.5 (2026-11-02)

### Fix

- reusing a merged run's ID replaces that run, and clean runs in full in the background (#317)

## v0.37.4 (2026-11-02)

### Fix

- stop at the deadline with a full report instead of being killed by the watchdog (#315)

## v0.37.3 (2026-10-23)

### Fix

- **review**: review a run against the commit it started from (#312)

## v0.37.2 (2026-10-23)

### Fix

- **plan**: show a running or commit-less run as running or review, not merged (#310)

## v0.37.1 (2026-10-22)

### Fix

- keep running runs and refuse stale worktrees when a run ID is reused (#308)

## v0.37.0 (2026-10-22)

### Feat

- **cli**: tell users when a newer blyte is out, and clean squash-merged runs automatically (#306)

## v0.36.0 (2026-10-21)

### Feat

- **agent**: nudge, then stop, fix runs that make no progress (#304)

## v0.35.2 (2026-10-21)

### Fix

- **dispatch**: say when the gate leaves CI steps out, and record them for review (#301)

## v0.35.1 (2026-10-21)

### Fix

- **clean**: recognise wip branches merged through a GitHub squash merge (#299)

## v0.35.0 (2026-10-21)

### Feat

- **init**: derive gates from CI matrix steps, step context and per-directory setup (#297)

## v0.34.0 (2026-10-19)

### Feat

- **research**: claim check, name check, and read-loop and fold-thrash detection (#294)

## v0.33.1 (2026-10-18)

### Fix

- **research**: quote-check the report when a research run stops without a passing gate (#290)

## v0.33.0 (2026-10-18)

### Feat

- **research**: claim_check example, and claim-check and R-V5b7 rerun results (#288)

## v0.32.5 (2026-10-18)

### Fix

- **research**: don't run a read root's core.fsmonitor when listing its files (#284)

## v0.32.4 (2026-10-18)

### Fix

- longer model idle timeout, and steer file searches to glob and grep (#282)

## v0.32.3 (2026-10-16)

### Fix

- **research**: read more citation forms and fail uncited code blocks (#279)

## v0.32.2 (2026-10-16)

### Fix

- **research**: check report quotes against the cited files (#276)

## v0.32.1 (2026-10-15)

### Fix

- **provider**: schedule gemini-4-argon pricing from 2026-12-01 (#274)

## v0.32.0 (2026-10-15)

### Feat

- **gemini**: stream responses with an idle timeout (#271)

## v0.31.0 (2026-10-15)

### Feat

- **agent**: the orchestrator dispatches early (#270)

## v0.30.1 (2026-10-15)

### Fix

- **cli**: report usage and cost when the watchdog stops a run (#266)

## v0.30.0 (2026-10-14)

### Feat

- **cli**: choose the default model during blyte skill install (#263)

## v0.29.1 (2026-10-14)

### Fix

- **agent**: return an error, not a panic, when read's end_line is before start_line (#262)

## v0.29.0 (2026-10-14)

### Feat

- **orchestrate**: headless orchestrator with a host dispatch tool (#260)

## v0.28.1 (2026-10-14)

### Fix

- **release**: bump blyte-agent's blyte-provider pin with the version (#257)

## v0.28.0 (2026-10-14)

### Feat

- publish to crates.io from dnf0/blyte (#255)

## v0.27.0 (2026-10-12)

### Feat

- **skill**: status line refreshes every 30s so dispatch costs update while idle (#253)

## v0.26.0 (2026-10-08)

### Feat

- **skill**: keep context rules in the global CLAUDE.md (#251)

## v0.25.0 (2026-10-07)

### Feat

- **dashboard**: tag jobs with the session that dispatched them
- **plan**: blyte plan lists a plan's tasks, their state and dispatch commands
- **orchestrate**: start a plan from blyte plan, not from blyte's source
- **skill**: installing for Claude Code sets the status line to blyte statusline
- **statusline**: blyte statusline, Claude Code's line with blyte's costs
- **config**: allow_read in blyte.toml for paths every dispatch may read
- **usage**: log a Claude Code session's dispatches under its session id

### Fix

- **dashboard**: a job's title is its task heading
- **agent**: an empty gate is skipped instead of run
- **statusline**: an --after command that does not read its input no longer kills blyte
- **plans**: dependencies are the plan's task ids in the Depends on clause
- **repl**: /state shows the instructions' length, not the whole prompt

## v0.24.0 (2026-10-07)

### Feat

- **init**: propose uv sync as the worktree setup for uv repositories
- **dispatch**: run blyte.toml's setup in each new worktree before the implementer
- **usage**: blyte cost and the session's combined cost in the REPL
- **usage**: give interactive sessions and dispatches ids the usage log can attribute
- **usage**: log every run's tokens and cost to a machine-wide usage file
- **repl**: blyte --orchestrate runs interactive blyte as the orchestrator that dispatches implementers
- **repl**: keep the conversation across prompts so a reply to the model's question has its context
- **agent**: orchestrator instructions: preamble, skill and the user's orchestrator.md
- **wait**: blyte wait blocks until dispatched runs finish and prints one line per run

### Fix

- **cli**: a one-word prompt is an error, so an unknown subcommand never starts an agent
- **shell**: let BLYTE_SESSION reach commands so dispatches inherit the session id
- **dispatch**: say when a plan heading is hidden inside an unclosed code block
- **gemini**: send a reply's text and tool calls back as one model turn
- **wait**: give a dispatch started just before blyte wait time to write its start file
- **agent**: show a tool's whole command on its event line instead of the first 70 characters
- **agent**: tell the orchestrator to start on the plan instead of reading --help
- **wait**: wait a grace period before calling a run dead, so a run that is writing its summary is not misreported
- **repl**: show the model's whole reply instead of cutting it at 80 characters

## v0.23.1 (2026-10-07)

### Perf

- **dashboard**: the Plans view builds only running plans and never overlaps requests (#243)

## v0.23.0 (2026-10-07)

### Feat

- **provider**: vertex/<model> reaches Gemini through Vertex AI with application-default credentials (#241)

## v0.22.0 (2026-10-06)

### Feat

- **dashboard**: every run belongs to a plan; a multi-repository plan is one plan with a lane per repository (#239)

## v0.21.1 (2026-10-06)

### Fix

- **skill**: dispatch plan tasks without a task file; review starts from the checks section (#237)

## v0.21.0 (2026-10-06)

### Feat

- **review**: --model-review asks the implementer model for a first review (trial) (#235)

## v0.20.0 (2026-10-06)

### Feat

- **dispatch**: take the task from --plan and --plan-task when no task file is given (#233)

## v0.19.0 (2026-10-06)

### Feat

- **review**: a checks section flags files and commits the task does not name (#231)

## v0.18.1 (2026-10-02)

### Fix

- **skill**: a task touching more than about 20 files names its script or is split (#226)

## v0.18.0 (2026-10-02)

### Feat

- tighter model timeouts and research report reminders (#223)

## v0.17.0 (2026-10-02)

### Feat

- **clean**: follow-up chains and squash-merged runs count as merged; a cheap dispatch-time clean (#220)

## v0.16.0 (2026-10-02)

### Feat

- **cli**: warn when the gate misses CI checks; flag a superseded blyte-research skill; skill guidance from heavy use (#218)

## v0.15.0 (2026-10-02)

### Feat

- **clean**: work merged into the run's base branch counts as merged; report sessions' merged worktrees (#216)

## v0.14.0 (2026-10-02)

### Feat

- **plans**: a dispatched plan file is its own plan, wherever it lives (#214)

## v0.13.0 (2026-10-01)

### Feat

- **cli**: blyte clean removes worktrees once their work is merged (#212)

## v0.12.0 (2026-10-01)

### Feat

- **plans**: follow-up tasks dispatched with a plan show as added during the work (#210)

## v0.11.2 (2026-10-01)

### Fix

- **dashboard**: an honest Needs attention list, running-only Plans, one colour per node (#208)

## v0.11.1 (2026-10-01)

### Fix

- gate slots stop eating deadlines, failing tests survive the output cut, Plans shows the run that counts (#206)

## v0.11.0 (2026-10-01)

### Feat

- honest errors (blocked, watchdog progress) and a 300-turn research default (#204)

## v0.10.0 (2026-10-01)

### Feat

- **cli**: the dashboard's Plans view; research reads the repository directly (#202)

## v0.9.0 (2026-10-01)

### Feat

- **cli**: research budget, update refreshes every skill copy, review flags outside reads (#200)

## v0.8.0 (2026-10-01)

### Feat

- **cli**: blyte dispatch --research, and run reports record the effort level (#198)

## v0.7.8 (2026-10-01)

### Fix

- **cli**: the dashboard names a dispatch after its repository, not its worktree's folder (#196)

## v0.7.7 (2026-10-01)

### Fix

- Node tool caches under the sandbox, and init drops overlapping pytest steps (#194)

## v0.7.6 (2026-10-01)

### Fix

- **cli**: the dispatch rules tell the model not to run the full suite itself (#192)

## v0.7.5 (2026-10-01)

### Fix

- **cli**: the running dashboard sees newly registered repos; init recognises python -m checks (#190)

## v0.7.4 (2026-09-30)

### Fix

- **cli**: linked worktrees use the main checkout's blyte.toml; init falls back when CI is stale (#188)

## v0.7.3 (2026-09-30)

### Fix

- **cli**: the repository registry gets one whole line per dispatch, and no temp repositories (#185)

## v0.7.2 (2026-09-30)

### Fix

- **provider**: the default Gemini model runs at high effort, as the docs say (#180)

## v0.7.1 (2026-09-30)

### Fix

- **cli**: a run never outlives --max-seconds by more than 30 s, and always leaves a report (#179)

## v0.7.0 (2026-09-30)

### Feat

- **cli**: blyte owns the dispatch workflow: verdicts, env, a proven init, a global dashboard (#178)

## v0.6.0 (2026-09-30)

### Feat

- **cli**: the dashboard in blyte's palette, type and mark (#177)

## v0.5.0 (2026-09-30)

### Feat

- **cli**: dashboard rows show the job id (#175)

## v0.4.0 (2026-09-30)

### Feat

- **cli**: blyte dashboard, a local page of running and recent jobs (#172)

## v0.3.0 (2026-09-30)

### Feat

- **cli**: blyte update installs the latest release, with --check and --rollback (#169)

## v0.2.3 (2026-09-30)

### Fix

- **license**: standardise on Apache-2.0 (#166)

## v0.2.2 (2026-09-30)

### Fix

- **cli**: Codex requests escalation for blyte dispatch; drop the untested labels (#164)

## v0.2.1 (2026-09-30)

### Fix

- **build**: the sibling crate pins follow the release version (#162)

## v0.2.0 (2026-09-30)

### Feat

- **agent**: load the repository's rules for agents on every run (#160)

## v0.1.1 (2026-09-30)

### Fix

- **cli**: skill install --no-default removes an earlier default block (#156)

## v0.1.0 (2026-09-29)

### Feat

- **cli**: read provider keys from ~/.config/blyte/env when they are not exported (#151)
- **agent**: the run report records the turn of each gate attempt (#146)
- **agent**: read takes several paths, so one call can bring several files into one turn (#136)
- **provider**: Gemini on Vertex AI with the user's Application Default Credentials (vertex/ model prefix) (#135)
- **agent**: the prompt shows the model how to batch independent calls in one turn (#134)
- **agent**: ungated, blyte re-runs the searches that found the problems before it stops (#122)
- **agent**: a gate retry runs the failing steps first and stops if they still fail (#121)
- **agent**: gates take a machine-wide slot, so parallel runs do not all build and test at once (#119)
- **cli**: blyte status shows what a running dispatch is doing (#118)
- **agent**: on Linux, commands can read only system directories, the workspace, tool caches and grants (#116)
- **cli**: blyte.toml records a repository's gate and budgets; blyte init detects them (#115)
- **cli**: blyte skill install --harness codex sets up Codex CLI as the orchestrator (#109)
- **cli**: installing the skill makes blyte Claude Code's default implementer, with parallel dispatch (#107)
- **cli**: blyte dispatch, blyte review and blyte skill install (#103)
- **cli**: the run report records the sandbox, network mode, read grants and withheld environment names (#100)
- **agent**: --network=off stops the commands blyte runs from connecting out (#99)
- **agent**: on Linux blyte's shell runs under Landlock, refusing writes outside the workspace (#97)
- **agent**: commands no longer inherit credential-looking environment variables (#96)
- **agent**: the macOS sandbox refuses reads of credential stores and .env files (#95)
- **agent**: --max-cost stops a run once list-price spend reaches the cap (#94)
- **provider**: ChatGPT-login provider (chatgpt/) (#92)
- **agent**: on macOS blyte's shell runs sandboxed, refusing writes outside the workspace (#91)
- **report**: keep each failed gate attempt's output; name the failing steps (#88)
- **provider**: OpenAI-compatible provider (openai/, openrouter/) (#82)
- **report**: model, tool and gate time per run, and calls per tool (#77)
- **cli**: the binary knows the commit it was built from (#76)
- **agent**: glob respects .gitignore and skips .git (#65)
- fast tools — persistent shell sessions, native ripgrep, one HTTP client (#63)
- **agent**: model-free harness benchmark (#62)
- **agent**: adaptive context — fold budget grows on re-fetch of folded content (#59)
- per-turn usage in the run report, and --fold-budget (#57)
- resilience — server retry hints, cost cap, journal and resume (#56)
- **agent**: fold notes (--fold-notes) (#55)
- folded default context, completeness review gate (--review), compact context (#53)
- **agent**: parallel tool calls travel as whole turn blocks (#51)
- **agent**: folded context and provider retry; superstate matches agy with history kept (#50)
- **agent**: state-window context keeps the last tool results in view (#48)
- native harness autonomous TDD gating (--tdd) (#47)
- native harness eval surface (run report, deadline, ablatable loop-breaker, effort parity) (#46)
- **agent**: implement harness-observed working set and loop-breaker guard (#44)
- **provider**: multi-provider cloud model discovery and interactive selection (#43)
- **cli**: unified interactive agent harness and headless solver (#42)
- **agent**: shell process groups and container seam parity (#41)
- **guard**: deterministic PreToolUse file read guard and AST shunting (#39)
- **daemon**: milestone-scoped test impact slicing (#38)
- **core**: add DaemonError::Blocked, unique milestone IDs, and strict delimiter matching
- **cli**: verify and test diamond DAG daemon execution from CLI
- **daemon**: wire DAG milestone transitions, checkpoint commits, and scoped rollback
- **core**: implement DAG milestone resolution and deadlock detection in advance_step
- **shunt**: implement native tool output shunting layer (Spotify Portal pattern) (#35)
- **daemon**: enable deterministic git rollback by default (#34)
- **daemon**: implement deterministic git rollback on verification failure (#33)
- **daemon**: add advisory gate mode to match superstate_mcp's stopping rule
- **daemon**: do not accept an unconditional gate pass as completion
- **daemon**: make the retry budget progress-aware
- **core**: implement automatic worktree merge and completion artifact on daemon success
- **mcp**: streamline tool catalog to strict detached handoff gateway
- **mcp**: support from_agent, to_agent, and turnkey resumption in superstate_handoff
- **cli**: add superstate state handoff subcommand for cross-agent transitions
- **core**: implement standardized cross-agent handoff artifact and resumption generator
- **core**: implement autonomous driver preset expansion for claude and agy
- **mcp**: add multi-daemon fleet visibility to state_list, state_status, and handoff
- **cli**: support multi-daemon fleet management, state-scoped PIDs, and worktree integration
- **core**: harden DaemonRunner with StepAdvancer, driver rescue, and rich retries
- **mcp**: support detached autonomous execution in superstate_handoff
- **cli**: implement detached daemon lifecycle and interrogation commands
- **core**: implement DaemonRunner for autonomous milestone execution
- **mcp**: add schema parity and end-to-end progressive verification
- **core**: implement infer_impacted_tests for automated test slicing
- **mcp**: support verify_stage and generous pre-merge timeout for progressive verification
- **mcp**: implement worktree_merge pre-merge regression verification gate
- **Task 6**: Full Verification, Binary Build & End-to-End Suite
- **Task 5**: Worktree Lifecycle Handlers (`crates/superstate-mcp/src/server.rs`)
- **mcp**: implement worktree_list, worktree_remove, and worktree_clean handlers
- **Task 4**: Maintenance, Reconciliation, DAG & Parameter Parity (`crates/superstate-mcp/src/server.rs`)
- **mcp**: implement maintenance, reconciliation, DAG tools, and parameter parity
- **Task 3**: Safety, Checkpoint, Rollback & Atomic Exec Handlers (`crates/superstate-mcp/src/server.rs`)
- **mcp**: implement state_checkpoint, state_rollback, and state_exec handlers
- **Task 2**: State Inspection, Status & Briefing Handlers (`crates/superstate-mcp/src/server.rs`)
- **mcp**: implement state_status, state_show, state_resume, and state_metrics handlers
- **mcp**: declare schemas for all CLI parity tools and parameters
- **cli,mcp**: default state init to in-place execution with explicit worktree opt-in and MCP tool parity
- **core**: record global goal in ExecutionState and render in turnkey prompts
- **cli**: add --ignore-untracked-glob support to state next for full agent-rules compatibility (#15)
- **worktree**: namespace worktree branches and paths by feature branch slug
- **mcp**: support branch-scoped state resolution for concurrent agents
- **cli**: add branch-scoped state resolution and state list command
- **core**: add branch-scoped state paths and worktree reverse lookup
- **mcp**: support multi-milestone handoff and sequential worktree transitions
- **cli**: add --milestones flag and automatic sequential worktree progression
- **worktree**: add current_branch detection and target active feature branch
- **core**: add MilestoneSpec and init_state_milestones DAG initialization
- **mcp**: implement superstate_preflight and superstate_handoff with tools/call dispatch
- **cli**: support direct state initialization from goal and verify-cmd
- native worktree milestone lifecycle (#11)
- **cli**: add superstate worktree subcommand with create, list, merge, remove
- **worktree**: implement worktree lifecycle engine with atomic merge and destroy
- **worktree**: implement reflink cache sharing powered by worktrunk
- **worktree**: scaffold superstate-worktree crate with worktrunk dependency
- **cli**: auto-initialize git baseline and harness exclusions in state init
- **state**: complete the command surface — sync, exec, doctor, validate, apply, resume, metrics, decompose
- **state**: add `checkpoint` and `rollback`
- **state**: share one command surface, target prompts by task, replay the ledger
- **state**: add `state ready` for DAG-unblocked task selection
- **cd**: add gated crates.io CD workflow and configure manifest dependency versions
- **cli**: implement unified superstate CLI, 5-step handshake, doctor, and documentation
- **rules,mcp**: implement minijinja guidance generator and native stdio MCP server
- **review**: implement daemon-less adversarial code review engine and diff analyzer
- **syntax**: implement native polyglot tree-sitter AST symbol extractor
- **core**: implement deterministic state machine, plan parser, and multi-gate verifier

### Fix

- **agent**: withhold AWS_PROFILE and AWS_DEFAULT_PROFILE with the credentials (#150)
- **cli**: skill install says Claude Code writes the plan and delegates, not plans and reviews (#148)
- **agent**: the run report keeps the head and the tail of a failed gate's output (#143)
- **agent**: the grep tool's fallback uses extended regex, so alternation matches without rg (#124)
- **agent**: gate slots never deadlock: only the blyte command takes them, and not from inside a gate (#123)
- **agent**: grep shows the matches inside a long line (#117)
- **cli**: the skill runs dispatch in the foreground in a headless session (#105)
- **agent**: commands keep the inherited PATH in front of the login profile's (#104)
- **agent**: an exhausted usage quota stops the run at once; ChatGPT login problems are authentication errors (#98)
- **agent**: the shell session recreates its temp directory before each command (#93)
- **agent**: ungated, the prompt says nothing checks the work and asks for a full test run (#89)
- **agent**: blyte tells the model to change nothing outside the repository (#87)
- **agent**: commands never inherit provider credentials or BLYTE_* configuration (#69)
- **agent**: the event log shows a read's line range (#58)
- **agent**: bound every tool result by size; grep fallback skips dependency trees (#52)
- **review**: ignore sigpipe on unix in code reviewer and test diagnostics
- **daemon**: ignore sigpipe on unix and enforce terminal rollback on failure
- **daemon**: pass --no-gpg-sign on in-place milestone checkpoint commits
- **core**: fail closed on initial deadlock and prevent prefix collisions in dependency satisfaction
- **daemon**: detect progress inside untracked directories
- **core**: fall back to root state.json on feature branch when branch state does not exist
- **core**: ensure state_path resolution in resume briefing and sanitize slug in handoff package
- **core**: ensure token-exact matching and agent-specific permission flags in driver preset resolution
- add cross-platform kill_pid support and eliminate concurrent completion.json race
- **core,e2e**: scope completion report by slug and verify genuine branch worktree isolation in fleet test
- **cli**: resolve daemon pid cleanup, ancestor state resolution, and cancel deduplication
- **core**: bound driver stderr note and write prompt to stdin in background thread
- **mcp**: relativize synthesized test cmd to worktree and enforce as blocking gate
- **mcp**: handle JSON-RPC notifications gracefully without responses
- **mcp**: align inputSchema naming, state_apply oneOf patch, and worktree slug matching
- **cli,mcp**: refine worktree defaults, exclude initialization, and MCP schema parity
- **core**: skip rendering global goal heading when goal is empty or whitespace
- **worktree**: stage pre-existing files in baseline commit before worktree creation
- **core**: centralize project root resolution and turnkey prompt state contract
- **cli**: address code review findings for state list and prompt path quoting
- **cli**: capture base_branch and safe unwrap in single goal init
- **core**: address Task 1 review findings in state machine and cli tests
- **mcp**: enforce verification gates, worktree merge, and preflight timeout in MCP server
- **cli**: robust cwd starts_with fallback and detached head test
- **cli**: guard detached HEAD in merge and active CWD in remove
- **cli**: validate base branch, prevent cache conflict, and add inner cwd tests
- **cli**: guard primary worktree and resolve repo root in merge and remove
- **state**: find the project's state from anywhere inside it
- **state**: use the relative-path-safe repo root everywhere
- **state**: accept checkbox plans and record gate failures in state
- **cd**: handle dry-run verification for interdependent workspace crates

### Refactor

- **agent**: remove the commit footer (it did not reduce git-inspection turns) (#86)
- remove --review and --tdd (the orchestrator owns completeness) (#70)
- remove the note tool; sweep dead code and unused dependencies (#68)
- remove the loop-breaker, working set and action ledger (#67)
- remove what did not earn its place (#66)
- rename superstate to blyte (#61)
- **mcp**: deduplicate daemon status resolution and harden test lifecycle
- **worktree**: simplify init status fallback check
- **ledger**: read both locations instead of migrating
- **ledger**: keep findings in an append-only file beside the state

### Perf

- **provider**: Anthropic requests mark cache breakpoints; cache writes count as input (#85)
- **agent**: a successful git commit reports the new commit and the tree state (#84)
- **agent**: read keeps lines up to 2,000 characters whole (#83)
- **provider**: Ollama thinking is off unless the model name ends in +think (#79)
- **agent**: the prompt asks for the gate's quick checks before stopping (#74)
- **agent**: a read from line 1 of a file that fits returns the whole file (#73)
- **agent**: a multi-line gate runs every step and reports all failures at once (#72)
- **agent**: read returns whole files up to 2,000 lines (#71)
- **agent**: lean session protocol and native glob (#64)
- **agent**: compact masks superseded outputs only at folds (#54)
- **agent**: keep a stable prompt prefix so Gemini's implicit cache applies (#49)
