# WPT Runner (`formal-web-wpt`)

Executes Web Platform Tests (WPT) against formal-web via the WebDriver
protocol and `wpt serve`.

## Running

```bash
# Default selection (controlled by tests/wpt/include.ini and tests/formal/include.ini)
rustup run 1.95.0 cargo run --release -- wpt

# Single test by path
rustup run 1.95.0 cargo run --release -- wpt dom/nodes/Element-hasAttribute.html

# WPT-test-relative path
rustup run 1.95.0 cargo run --release -- wpt vendor/wpt/dom/nodes/Element-hasAttribute.html

# Formal test
rustup run 1.95.0 cargo run --release -- wpt formal/load-event-fires.html

# List selected tests without executing them
rustup run 1.95.0 cargo run --release -- wpt --list

# Headed mode (show browser window)
rustup run 1.95.0 cargo run --release -- wpt --headed
```

The WPT runner is also re-executable directly after the initial build:

```bash
target/release/formal-web-wpt dom/nodes/Element-hasAttribute.html
```

## CodSpeed benchmark

`benches/wpt_run.rs` runs the default WPT selection through
`target/release/formal-web-wpt` once and reports the elapsed time per executed
test to CodSpeed. Dividing by the executed test count keeps the benchmark's
baseline comparable when tests are added to the default selection. Build the
runner, embedder, and helper processes first; the benchmark launches them from
`target/release`. On Linux use the Boa backend for content and build the
embedder, because the V8 backend build is limited to aarch64-apple-darwin. It
fails when the runner exits non-zero, so unexpected WPT results fail the job.
Passing tests are not printed; a failing run prints the failure lines and
messages only.

A monitor thread samples the resident set of the benchmark's whole process
tree every 500 ms, uses the first sample at least 5 seconds in as the settled
baseline, and publishes the peak RSS and post-settle growth as separate
CodSpeed benchmarks next to the per-test time. The run fails when post-settle
RSS growth exceeds 128 MiB or when any process it saw is still alive after the
runner exits; the WPT runner also kills the browser's process group on
teardown so helper processes exit with it. The benchmark prints the per-test
time, its change against the previous local run, and the process-tree memory
summary. Set `CODSPEED_ENV=1` on a local run so the metrics are written to the
CodSpeed results directory, matching what the CI action does.

```bash
# macOS default fast path (V8, IOSurface, AVFoundation)
cargo build --release --locked -p content -p graphics -p net -p embedder -p wpt_runner
cargo bench -p wpt_runner --bench wpt_run

# Linux cross-platform path (Boa, CPU readback, GStreamer, software Vulkan)
cargo build --release --locked --no-default-features --features boa,media -p content
cargo build --release --locked -p graphics -p net -p embedder -p wpt_runner
cargo bench -p wpt_runner --bench wpt_run
```

On Linux the embedder's winit event loop requires an X display, so the CI job
starts `Xvfb` and sets `DISPLAY` before running the benchmark. The `Benchmarks`
job in `.github/workflows/codspeed.yml` builds both the frame and WPT walltime
benchmarks and runs them in the walltime pass of one action invocation on the
CodSpeed macro runner `codspeed-macro-x64-ryzen-9950x-ubuntu-24-04` on push to
`main`, on pull requests, and on manual `workflow_dispatch`. Keep that runner
label fixed so CodSpeed compares against the same machine over time.

## Architecture

`wpt_runner::run` loads the selection (`tests/wpt/include.ini`) and the
expectations (`tests/wpt/meta/`), starts `wpt serve` through Python and the
`formal-web-embedder` WebDriver server, and then per test navigates, waits for
completion, and compares the result against the metadata. The browser and
`wpt serve` are each spawned in their own process group: dropping the browser
kills its whole process group, and `wpt serve` is signalled as a group, so a
crashed or restarted browser cannot leave helper processes behind. `build.rs` prebuilds the helper binaries into
`target/release/`; when the invoking binary is not
`target/release/formal-web-wpt`, the runner builds that binary for the target
profile and re-execs it, so the runner and component binaries share one
profile.

## Python dependency

The `wpt serve` subprocess requires a Python 3 interpreter with:

- **`ssl` module** — needed by `wptserve` for HTTPS support
- **`venv` module** — needed by `wpt` to set up its virtual environment
- **Working system libraries** — `pyexpat` (expat), `_ssl` (OpenSSL)

### Version detection

The runner discovers a working Python via `resolve_python_interpreter()`:

1. `PYTHON` environment variable (user override)
2. `python3` — fallback
3. `python3.10`, `python3.11`, `python3.12`, `python3.13`

Each candidate is tested with `python3 -c "import ssl; import venv"`. A plain
`--version` check is insufficient because several macOS Python installs pass
`--version` but fail at runtime:

| Python | `--version` | `import ssl` | `import venv` | Root cause |
|--------|-------------|--------------|---------------|------------|
| Homebrew 3.14 | ✅ | ✅ | ❌ | `pyexpat` references `_XML_SetAllocTrackerActivationThreshold` not in system expat |
| pyenv 3.10.7  | ✅ | ❌ | ✅ | `_ssl` needs `openssl@1.1` which was uninstalled |
| Homebrew 3.12 | ✅ | ✅ | ✅ | Works |

### Absolute path resolution

Once a working interpreter is found, `resolve_to_absolute()` resolves it to an
absolute path by running `python3 -c "import sys; print(sys.executable)"`. This
bypasses pyenv shims and `.python-version` file interference when the
subprocess working directory changes to `vendor/wpt/` (which contains a
`.python-version` file requesting Python 3.9, which may not be installed).

## Test selection

- **`tests/wpt/include.ini`** — Controls which WPT tests run by default.
  Uses `skip: true` at the root with `skip: false` opt-ins per file/directory.
  A section's path is built from its indentation: every two spaces of indent
  is one path component, and a section appends to the sections above it that
  are less indented, so `html/foo/bar.html` is `[html]`, then `  [foo]`, then
  `    [bar.html]`.  A section indented under the wrong parent selects the
  wrong path, and the runner reports that path as missing.
- **`tests/formal/include.ini`** — Same for local formal tests under
  `tests/formal/tests/`.
- **`tests/wpt/meta/`** — WPT metadata (`.ini` files) that declare expected
  results and disable individual tests with TODO reasons.
- **`tests/formal/meta/`** — Same for formal tests.

### Updating metadata when sub-tests start passing

When a task unlocks new passes within a test file, the metadata for that file
must be updated so the default run (`cargo run --release -- wpt`) reports
`unexpected=0`.

**Workflow:**

1. Run the test file in isolation to see which sub-tests still fail:
   ```bash
   cargo run --release -- wpt path/to/test.any.js 2>&1
   ```
2. Remove `expected:` lines from the test's `.ini` file for sub-tests that
   now pass.
3. Add `expected:` lines for any sub-tests that still fail due to
   infrastructure gaps (e.g. missing platform objects like `Blob`,
   `MessageChannel`, unsupported `ResizableArrayBuffer`, etc.), with a
   `# TODO:` comment naming the missing feature.
4. If all sub-tests now pass, remove the file-level `expected: FAIL` or
   `disabled:` line entirely so the test counts as `expected PASS`.
5. Re-run the default suite and confirm `unexpected=0`.

See `tests/wpt/meta/README.md` for the metadata file format.

## Troubleshooting

### Python `ssl` / `venv` errors

```text
Error: ... python3.14 ... exited with return code 1
```

The `wpt serve` subprocess cannot create a virtual environment. Check which
Python is being resolved:

```bash
# Test candidates the runner will try
for cmd in python3 python3.10 python3.11 python3.12; do
  echo -n "$cmd: "; $cmd -c "import ssl; import venv; print('ok')" 2>&1
done
```

Set `PYTHON` to force a specific interpreter:

```bash
PYTHON=python3.12 target/release/formal-web-wpt <test>
```

### Build errors with `boa_gc`

```text
note: there are multiple different versions of crate `boa_gc` in the dependency graph
```

Stale artifacts in `target/helper-prebuild/` or `target/wpt-prebuild/`. Clean
those directories and retry:

```bash
rm -rf target/helper-prebuild target/wpt-prebuild
```
