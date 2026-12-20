#!/usr/bin/env bash
set -euo pipefail

# M1A native corpus qualification gate for pinned real-world Java repositories.
# Formats an isolated disposable copy inside RUNNER_TEMP using explicit batched
# paths from a NUL-delimited manifest, verifies idempotency and Java-only diffs,
# runs the pinned upstream native smoke or full suite, and summarizes JUnit XML
# test reports.

usage() {
  cat >&2 <<'EOF'
Usage: m1a-native-gate.sh <project> <abs-corpus-dir> <abs-jux-bin> <pinned-sha> <expected-files>

Arguments:
  project         One of: guava, spring-framework, commons-lang
  abs-corpus-dir  Absolute path to clean pinned checkout (read-only; never modified)
  abs-jux-bin     Absolute path to built jux binary
  pinned-sha      Expected 40-char lowercase Git commit SHA
  expected-files  Expected number of regular .java files (positive integer)

Optional environment variables:
  RUNNER_TEMP           Required absolute path to writable temporary directory
  JUX_NATIVE_GATE_MODE   "formatted" (default) or "baseline" (unformatted upstream diagnostic)
  JUX_NATIVE_GATE_SCOPE  "full" (default) or "smoke"
EOF
}

fail() {
  echo "m1a-native-gate: ERROR: $*" >&2
  exit 1
}

log() {
  echo "m1a-native-gate: $*"
}

if [[ "$#" -ne 5 ]]; then
  usage
  exit 2
fi

PROJECT="$1"
CORPUS_DIR="$2"
JUX_BIN="$3"
EXPECTED_SHA="$4"
EXPECTED_FILES="$5"
MODE="${JUX_NATIVE_GATE_MODE:-formatted}"
SCOPE="${JUX_NATIVE_GATE_SCOPE:-full}"

# Fixed dispatch table allowlist: never execute arbitrary external shell commands.
case "$PROJECT" in
  guava | spring-framework | commons-lang) ;;
  *)
    fail "unsupported project '$PROJECT' (expected one of: guava, spring-framework, commons-lang)"
    ;;
esac

case "$MODE" in
  formatted | baseline) ;;
  *)
    fail "unsupported JUX_NATIVE_GATE_MODE '$MODE' (expected 'formatted' or 'baseline')"
    ;;
esac

smoke_classes=()
case "$SCOPE/$PROJECT" in
  full/*) ;;
  smoke/guava)
    smoke_classes=(com.google.common.base.StringsTest com.google.common.base.SplitterTest)
    ;;
  smoke/commons-lang)
    smoke_classes=(org.apache.commons.lang3.StringUtilsTest org.apache.commons.lang3.time.DurationFormatUtilsTest)
    ;;
  smoke/spring-framework)
    smoke_classes=(org.springframework.util.StringUtilsTests org.springframework.core.ResolvableTypeTests)
    ;;
  *) fail "unsupported native scope '$SCOPE' for $PROJECT" ;;
esac

# Validate all positional arguments and RUNNER_TEMP strictly.
case "$CORPUS_DIR" in
  /*) ;;
  *) fail "corpus directory must be an absolute path: $CORPUS_DIR" ;;
esac
[[ -d "$CORPUS_DIR" ]] || fail "corpus directory does not exist: $CORPUS_DIR"

case "$JUX_BIN" in
  /*) ;;
  *) fail "jux binary path must be an absolute path: $JUX_BIN" ;;
esac
[[ -f "$JUX_BIN" && -x "$JUX_BIN" ]] || fail "jux binary is not an executable file: $JUX_BIN"

[[ "$EXPECTED_SHA" =~ ^[0-9a-f]{40}$ ]] || fail "expected SHA must be 40 lowercase hex chars: $EXPECTED_SHA"
[[ "$EXPECTED_FILES" =~ ^[1-9][0-9]*$ ]] || fail "expected file count must be a positive integer: $EXPECTED_FILES"

if [[ -z "${RUNNER_TEMP:-}" ]]; then
  fail "RUNNER_TEMP must be set to a writable temporary directory"
fi
case "$RUNNER_TEMP" in
  /*) ;;
  *) fail "RUNNER_TEMP must be an absolute path: $RUNNER_TEMP" ;;
esac
[[ -d "$RUNNER_TEMP" && -w "$RUNNER_TEMP" ]] || fail "RUNNER_TEMP is not a writable directory: $RUNNER_TEMP"

canonical_input="$(cd "$CORPUS_DIR" && pwd -P)"
canonical_temp="$(cd "$RUNNER_TEMP" && pwd -P)"

case "$canonical_temp" in
  "$canonical_input" | "$canonical_input"/*)
    fail "RUNNER_TEMP ($canonical_temp) must not be inside corpus checkout ($canonical_input)"
    ;;
esac

# Verify pinned commit SHA and clean state on the read-only input checkout.
actual_sha="$(git -C "$canonical_input" rev-parse --verify HEAD 2>/dev/null || true)"
if [[ "$actual_sha" != "$EXPECTED_SHA" ]]; then
  fail "pinned SHA mismatch in $canonical_input: got '${actual_sha:-<none>}', expected '$EXPECTED_SHA'"
fi

input_dirty="$(git -C "$canonical_input" status --porcelain=v1 --untracked-files=all)"
if [[ -n "$input_dirty" ]]; then
  fail "input corpus checkout $canonical_input is not clean; refusing to copy dirty state"
fi

# Create a fresh disposable workspace inside RUNNER_TEMP (never write to input checkout).
work_root="$(mktemp -d "${canonical_temp%/}/jux-m1a-${PROJECT}.XXXXXX")"
cleanup() {
  rm -rf -- "$work_root"
}
trap cleanup EXIT

repo_copy="$work_root/repo"
manifest="$work_root/java-files.nul"
post_manifest="$work_root/java-files-post.nul"
preexisting_reports="$work_root/preexisting-reports.nul"

# Copy without dereferencing symlinks (-P) while preserving executable wrapper permissions (-p).
cp -RPp "$canonical_input" "$repo_copy"
canonical_copy="$(cd "$repo_copy" && pwd -P)"

if [[ "$canonical_copy" == "$canonical_input" ]]; then
  fail "disposable copy resolved to input corpus directory"
fi

copy_sha="$(git -C "$canonical_copy" rev-parse --verify HEAD)"
if [[ "$copy_sha" != "$EXPECTED_SHA" ]]; then
  fail "copied repo SHA mismatch: got '$copy_sha', expected '$EXPECTED_SHA'"
fi

copy_dirty_before="$(git -C "$canonical_copy" status --porcelain=v1 --untracked-files=all)"
if [[ -n "$copy_dirty_before" ]]; then
  fail "disposable copy is unexpectedly dirty before formatting"
fi

# Enumerate regular .java files without following symlinks (-P, -type f),
# matching Rust's Path::extension() == Some("java") (`?*.java`).
enumerate_java_manifest() {
  local root_dir="$1"
  local out_file="$2"
  find -P "$root_dir" -path "$root_dir/.git" -prune -o -type f -name '?*.java' -print0 \
    | LC_ALL=C sort -z > "$out_file"
}

LAST_MANIFEST_COUNT=0
validate_manifest() {
  local root_dir="$1"
  local manifest_file="$2"
  local count=0
  local file_path

  while IFS= read -r -d '' file_path; do
    if [[ -L "$file_path" || ! -f "$file_path" ]]; then
      fail "manifest entry is not a regular non-symlink file: $file_path"
    fi
    case "$file_path" in
      "$root_dir"/*) ;;
      *) fail "manifest entry escapes disposable copy root: $file_path" ;;
    esac
    case "$file_path" in
      *"/../"* | *"/.." | "../"*) fail "manifest entry contains parent traversal: $file_path" ;;
    esac
    count=$((count + 1))
  done < "$manifest_file"

  LAST_MANIFEST_COUNT="$count"
}

enumerate_java_manifest "$canonical_copy" "$manifest"
validate_manifest "$canonical_copy" "$manifest"
manifest_count="$LAST_MANIFEST_COUNT"
if [[ "$manifest_count" -ne "$EXPECTED_FILES" ]]; then
  fail "expected $EXPECTED_FILES .java files in $PROJECT copy, found $manifest_count"
fi

log "project=$PROJECT mode=$MODE scope=$SCOPE pinned_sha=$EXPECTED_SHA expected_files=$EXPECTED_FILES manifest_files=$manifest_count"

invoke_jux_batch() {
  local jux_mode="$1"
  shift
  case "$jux_mode" in
    write)
      "$JUX_BIN" fmt -- "$@"
      ;;
    check)
      "$JUX_BIN" fmt --check -- "$@"
      ;;
    *)
      fail "internal error: invalid jux mode '$jux_mode'"
      ;;
  esac
}

LAST_BATCH_PROCESSED=0
run_jux_batched() {
  local jux_mode="$1"
  local manifest_file="$2"
  local batch_size=200
  local -a batch=()
  local processed=0
  local file_path

  while IFS= read -r -d '' file_path; do
    batch+=("$file_path")
    if (( ${#batch[@]} >= batch_size )); then
      invoke_jux_batch "$jux_mode" "${batch[@]}"
      processed=$((processed + ${#batch[@]}))
      batch=()
    fi
  done < "$manifest_file"

  if (( ${#batch[@]} > 0 )); then
    invoke_jux_batch "$jux_mode" "${batch[@]}"
    processed=$((processed + ${#batch[@]}))
  fi

  if [[ "$processed" -ne "$EXPECTED_FILES" ]]; then
    fail "jux fmt ($jux_mode) processed $processed files, expected $EXPECTED_FILES"
  fi
  LAST_BATCH_PROCESSED="$processed"
}

LAST_CHANGED_FILES=0
audit_java_only_changes() {
  local root_dir="$1"
  local changed_count=0
  local status_entry
  local xy
  local rel_path
  local base_name

  while IFS= read -r -d '' status_entry; do
    xy="${status_entry:0:2}"
    rel_path="${status_entry:3}"

    # Only tracked working-tree modifications (" M") are permitted.
    # Forbid added, untracked, deleted, renamed, copied, staged, or type-changed files.
    if [[ "$xy" != " M" ]]; then
      fail "forbidden git status '$xy' after formatting: $rel_path"
    fi

    base_name="${rel_path##*/}"
    if [[ "$rel_path" != *.java || "$base_name" == ".java" ]]; then
      fail "non-Java file modified by formatting: $rel_path"
    fi

    if [[ -L "$root_dir/$rel_path" || ! -f "$root_dir/$rel_path" ]]; then
      fail "modified path is no longer a regular non-symlink file: $rel_path"
    fi

    changed_count=$((changed_count + 1))
  done < <(git -C "$root_dir" status --porcelain=v1 -z --untracked-files=all)

  LAST_CHANGED_FILES="$changed_count"
}

formatted_processed=0
recheck_processed=0
changed_files=0
second_check_exit="skipped-baseline"

if [[ "$MODE" == "formatted" ]]; then
  log "running batched jux fmt write pass on $manifest_count files..."
  run_jux_batched write "$manifest"
  formatted_processed="$LAST_BATCH_PROCESSED"

  log "running batched jux fmt --check pass on $manifest_count files..."
  run_jux_batched check "$manifest"
  recheck_processed="$LAST_BATCH_PROCESSED"
  second_check_exit=0

  enumerate_java_manifest "$canonical_copy" "$post_manifest"
  validate_manifest "$canonical_copy" "$post_manifest"
  post_count="$LAST_MANIFEST_COUNT"
  if [[ "$post_count" -ne "$EXPECTED_FILES" ]]; then
    fail "post-format .java file count changed: got $post_count, expected $EXPECTED_FILES"
  fi

  audit_java_only_changes "$canonical_copy"
  changed_files="$LAST_CHANGED_FILES"
  log "format_audit: formatted_processed=$formatted_processed changed_files=$changed_files recheck_processed=$recheck_processed second_check_exit=$second_check_exit"
else
  log "baseline mode: skipping jux fmt on fresh unformatted copy"
fi

# Snapshot any pre-existing TEST-*.xml files so we only count reports produced by this run.
find -P "$canonical_copy" -path "$canonical_copy/.git" -prune -o -type f -name 'TEST-*.xml' -print0 \
  > "$preexisting_reports"

prepare_guava_wrapper() {
  local jar=".mvn/wrapper/maven-wrapper.jar"
  local sha256="3d8f20ce6103913be8b52aef6d994e0c54705fb527324ceb9b835b338739c7a8"
  # The pinned wrapper's quiet wget does not retry every transient HTTP error.
  if [[ -f "$jar" ]] && printf '%s  %s\n' "$sha256" "$jar" | shasum -a 256 -c --status; then
    return 0
  fi
  curl --fail --silent --show-error --location --retry 3 --retry-all-errors --max-time 30 \
    --output "$jar" \
    'https://repo.maven.apache.org/maven2/org/apache/maven/wrapper/maven-wrapper/3.3.2/maven-wrapper-3.3.2.jar' \
    || return
  printf '%s  %s\n' "$sha256" "$jar" | shasum -a 256 -c
}

# Fixed native build & test dispatch table (never accepts arbitrary commands).
run_native_suite() {
  local project="$1"
  local repo_dir="$2"
  (
    cd "$repo_dir"
    if [[ "$project" == guava ]]; then
      prepare_guava_wrapper || exit "$?"
    fi
    case "$SCOPE/$project" in
      smoke/guava)
        test_classes="$(IFS=,; echo "${smoke_classes[*]}")"
        # The Java 9 module descriptor in guava-testlib needs the packaged Guava JAR.
        ./mvnw -B -ntp '-P!standard-with-extra-repos' -Dtoolchain.skip -Dsurefire.toolchain.version=21 \
          -pl guava-tests -am "-Dtest=$test_classes" -Dsurefire.failIfNoSpecifiedTests=false package
        ;;
      smoke/spring-framework)
        test_filters=()
        for class in "${smoke_classes[@]}"; do
          test_filters+=(--tests "$class")
        done
        ./gradlew --no-daemon --no-build-cache :spring-core:test "${test_filters[@]}"
        ;;
      full/guava)
        # Step 1 prepares the reactor only; Step 2 (verify) is mandatory and runs tests on toolchain 21.
        ./mvnw -B -Dtoolchain.skip install -U -DskipTests=true -f pom.xml \
          && ./mvnw -B '-P!standard-with-extra-repos' -Dtoolchain.skip verify -U -Dmaven.javadoc.skip=true -Dsurefire.toolchain.version=21 -f pom.xml
        ;;
      full/spring-framework)
        ./gradlew --no-daemon --no-build-cache test
        ;;
      smoke/commons-lang)
        test_classes="$(IFS=,; echo "${smoke_classes[@]}")"
        mvn -B -ntp "-Dtest=$test_classes" test
        ;;
      full/commons-lang)
        mvn -B verify
        ;;
      *)
        echo "m1a-native-gate: ERROR: unsupported project in native dispatch: $project" >&2
        return 2
        ;;
    esac
  )
}

summarize_native_reports() {
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
  python3 "$script_dir/native_reports.py" "$1" "$SCOPE" "$EXPECTED_SHA" "$2" "$3" "${smoke_classes[@]}"
}

log "running upstream native $SCOPE suite for $PROJECT in disposable copy..."
native_exit=0
native_started=$SECONDS
run_native_suite "$PROJECT" "$canonical_copy" || native_exit=$?
log "native_suite_exit=$native_exit native_suite_elapsed_seconds=$((SECONDS - native_started))"

report_exit=0
summarize_native_reports "$PROJECT" "$canonical_copy" "$preexisting_reports" || report_exit=$?
log "summary: project=$PROJECT mode=$MODE scope=$SCOPE pinned_sha=$EXPECTED_SHA expected_files=$EXPECTED_FILES changed_files=$changed_files second_check_exit=$second_check_exit native_exit=$native_exit report_check_exit=$report_exit"

if [[ "$native_exit" -ne 0 ]]; then
  fail "upstream native build/test failed for $PROJECT with exit code $native_exit"
fi

if [[ "$report_exit" -ne 0 ]]; then
  fail "native test report verification failed for $PROJECT with exit code $report_exit"
fi

log "PASS: $PROJECT ($EXPECTED_SHA) passed formatting, idempotency check, and native tests"
