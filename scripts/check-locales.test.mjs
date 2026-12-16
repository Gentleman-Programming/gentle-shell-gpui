// Tests for scripts/check-locales.mjs. Run with `node --test scripts/`.
// Each test builds a tiny project in a temp directory and runs the script on it.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const SCRIPT = join(dirname(fileURLToPath(import.meta.url)), "check-locales.mjs");
const made = [];
after(() => made.forEach((dir) => rmSync(dir, { recursive: true, force: true })));

const EMPTY_ALLOW = { brands: ["Gentle Shell"], commands: ["esc"], untranslatable: [], known_untranslated: [] };

/** A project with catalogs in step, one source file per entry of `sources`, and an allow list. */
function project(sources, allow = EMPTY_ALLOW) {
  const root = mkdtempSync(join(tmpdir(), "check-locales-"));
  made.push(root);
  const write = (path, text) => {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  };
  write("crates/core/locales/en.json", JSON.stringify({ "a.b": "A" }));
  write("crates/core/locales/es.json", JSON.stringify({ "a.b": "Uno" }));
  write("scripts/locale-literals.allow.json", JSON.stringify(allow));
  for (const [path, text] of Object.entries(sources)) write(path, text);
  return root;
}

function check(root) {
  const run = spawnSync(process.execPath, [SCRIPT, root], { encoding: "utf8" });
  return { code: run.status, out: run.stdout, err: run.stderr };
}

const UI = "crates/app/src/ui.rs";

test("a new hardcoded .label(\"Save all\") fails with file, line, literal and a hint", () => {
  const root = project({ [UI]: 'fn view() {\n    button\n        .label("Save all")\n}\n' });
  const { code, err } = check(root);
  assert.equal(code, 1);
  assert.match(err, /crates\/app\/src\/ui\.rs:3: hardcoded text "Save all" in \.label\(/);
  assert.match(err, /use language::text\(cx, "…"\)/);
  assert.match(err, /locale-literals\.allow\.json/);
});

test("every text sink is caught, including a literal inside format!", () => {
  const sinks = [
    'x.child("Hello there")',
    'x.tooltip("Hello there")',
    'x.title("Hello there")',
    'x.placeholder("Hello there")',
    'x.description("Hello there")',
    'PopupMenuItem::new("Hello there")',
    'ui::chip("Hello there", c)',
    'ui::hint([ui::kbd("↵")], "go")',
    'x.child(format!("Hello {name}"))',
  ];
  for (const sink of sinks) {
    const { code, err } = check(project({ [UI]: `fn v() { ${sink}; }\n` }));
    assert.equal(code, 1, sink);
    assert.match(err, /hardcoded text/, sink);
  }
});

test("dialog buttons and toast notifications are checked sinks too", () => {
  const sinks = [
    'd.ok_text("Go back")',
    'd.cancel_text("Ignore it")',
    'x.message("Nothing to undo")',
    'Notification::info("Copied to the clipboard")',
    'Notification::warning("The folder is gone")',
    'Notification::success("Saved the layout")',
    'Notification::error("Could not reach the machine")',
    'Notification::success(format!("Copied {count} files"))',
    'Notification::info(\n    "No agent here yet",\n)',
    'x.message(format!("Deleted {name}"))',
    'd.ok_text(format!("Remove {name}"))',
    'gpui_kit::component::notification::Notification::success("Saved the layout")',
  ];
  for (const sink of sinks) {
    const { code, err } = check(project({ [UI]: `fn v() { ${sink}; }\n` }));
    assert.equal(code, 1, sink);
    assert.match(err, /hardcoded text/, sink);
  }
});

test("a drawn text or a variable in a dialog or toast sink passes", () => {
  const ok = [
    'd.ok_text(language::text(cx, "a.b"))',
    'd.cancel_text(keep.clone())',
    'x.message(&words)',
    'failure.message()',
    'Notification::info(language::text(cx, "a.b"))',
    'Notification::warning(message)',
    'Notification::success(copied.clone())',
    'Notification::error(format!("{name}: {error}"))',
    // `.message(` stays literal-only: an error's own text is not app copy.
    'x.message(failure.message())',
  ];
  const root = project({ [UI]: `fn v() {\n${ok.map((s) => `    ${s};`).join("\n")}\n}\n` });
  const { code, err } = check(root);
  assert.equal(code, 0, err);
});

test("a label() call in a dialog button or a toast fails (the umbrella #856 shape)", () => {
  const source = [
    "fn view() {",
    "    dialog.ok_text(Foo::Bar.label()).cancel_text(Foo::Baz.label());",
    "}",
  ].join("\n");
  const { code, err } = check(project({ [UI]: source }));
  assert.equal(code, 1);
  assert.match(err, /ui\.rs:2: hardcoded text via "Foo::Bar\.label\(\)" in \.ok_text\(/);
  assert.match(err, /ui\.rs:2: hardcoded text via "Foo::Baz\.label\(\)" in \.cancel_text\(/);
  assert.match(err, /use language::text\(cx, "…"\)/);
});

test("a label()-style call as a dialog or toast argument fails", () => {
  const sources = [
    'Notification::info(Foo::Bar.label())',
    'Notification::warning(why.to_string())',
    'Notification::error(why.title())',
    'Notification::success(Foo::Bar.name())',
    'd.ok_text(Foo::Bar.display())',
    'd.cancel_text(last.label().clone())',
    'd.ok_text(label(choice))',
  ];
  for (const sink of sources) {
    const { code, err } = check(project({ [UI]: `fn v() { ${sink}; }\n` }));
    assert.equal(code, 1, sink);
    assert.match(err, /hardcoded text via/, sink);
  }
});

test("a catalog lookup, a variable or a placeholder format! passes a dialog or toast", () => {
  const ok = [
    'd.ok_text(language::text(cx, "a.b"))',
    'd.cancel_text(keep)',
    'd.cancel_text(&keep)',
    'd.ok_text(keep.clone())',
    'Notification::info(text(cx, "a.b"))',
    'Notification::warning(format!("{} {}", a, b))',
    'Notification::error(format!("{why:#}"))',
    'Notification::success(message.clone())',
    'Notification::info(self.word)',
  ];
  const root = project({ [UI]: `fn v() {\n${ok.map((s) => `    ${s};`).join("\n")}\n}\n` });
  const { code, err } = check(root);
  assert.equal(code, 0, err);
});

test("an allow-list entry can name a label() expression, and it needs a reason", () => {
  const sources = { [UI]: "fn v() { d.ok_text(Foo::Bar.label()); }\n" };
  const entry = { file: UI, literal: "Foo::Bar.label()" };
  const bare = check(project(sources, { ...EMPTY_ALLOW, untranslatable: [entry] }));
  assert.equal(bare.code, 1);
  assert.match(bare.err, /needs a "reason"/);
  const reasoned = { ...entry, reason: "sample text in a fixture view" };
  const listed = check(project(sources, { ...EMPTY_ALLOW, untranslatable: [reasoned] }));
  assert.equal(listed.code, 0, listed.err);
});

test("a dialog or toast literal inside #[cfg(test)] passes", () => {
  const source = [
    "fn view() {}",
    "#[cfg(test)]",
    "mod tests {",
    '    fn t() { Notification::info("Blocked: T12"); d.ok_text("Go back"); }',
    "}",
  ].join("\n");
  const { code, err } = check(project({ [UI]: source }));
  assert.equal(code, 0, err);
});

test("brands, commands, punctuation, digits, paths and placeholders pass", () => {
  const ok = [
    'x.label("Gentle Shell")',
    'x.child("·")',
    'x.child("  ")',
    'x.child("42")',
    'x.child("esc")',
    'x.tooltip("--json")',
    'x.tooltip("~/src/app")',
    'x.tooltip("https://example.com/x")',
    'x.child("{} Gentle Shell {}…")',
    'x.child(format!("{a}/{b}"))',
    'x.child(language::text(cx, "a.b"))',
  ];
  const root = project({ [UI]: `fn v() {\n${ok.map((s) => `    ${s};`).join("\n")}\n}\n` });
  const { code, err } = check(root);
  assert.equal(code, 0, err);
});

test("a literal inside #[cfg(test)] passes, one after it is still checked", () => {
  const source = [
    "fn view() {}",
    "#[cfg(test)]",
    "mod tests {",
    '    fn t() { let s = "}"; x.label("Save all"); if true { y.child(\'{\'); } }',
    "}",
    'fn later() { x.label("Brand new text"); }',
  ].join("\n");
  const { code, err } = check(project({ [UI]: source }));
  assert.equal(code, 1);
  assert.doesNotMatch(err, /Save all/);
  assert.match(err, /ui\.rs:6: hardcoded text "Brand new text"/);
});

test("test files and comments are not scanned", () => {
  const root = project({
    "crates/app/src/tests.rs": 'fn t() { x.label("Save all"); }\n',
    "crates/app/src/tests/more.rs": 'fn t() { x.label("Save all"); }\n',
    "crates/app/src/view_tests.rs": 'fn t() { x.label("Save all"); }\n',
    [UI]: '// x.label("Save all")\n/* x.child("Save all") */\nfn v() {}\n',
  });
  const { code, err } = check(root);
  assert.equal(code, 0, err);
});

test("a listed literal passes; a stale entry fails and says to delete it", () => {
  const sources = { [UI]: 'fn v() { x.label("Save all"); }\n' };
  const entry = { file: UI, literal: "Save all" };
  const listed = check(project(sources, { ...EMPTY_ALLOW, known_untranslated: [entry] }));
  assert.equal(listed.code, 0, listed.err);

  const stale = check(project({ [UI]: "fn v() {}\n" }, { ...EMPTY_ALLOW, known_untranslated: [entry] }));
  assert.equal(stale.code, 1);
  assert.match(
    stale.err,
    /locale-literals\.allow\.json: the entry for crates\/app\/src\/ui\.rs "Save all" no longer matches/,
  );
  assert.match(stale.err, /delete it/);
});

test("an untranslatable entry needs a reason", () => {
  const sources = { [UI]: 'fn v() { x.label("Save all"); }\n' };
  const entry = { file: UI, literal: "Save all" };
  const bare = check(project(sources, { ...EMPTY_ALLOW, untranslatable: [entry] }));
  assert.equal(bare.code, 1);
  assert.match(bare.err, /needs a "reason"/);
  const reasoned = check(project(sources, { ...EMPTY_ALLOW, untranslatable: [{ ...entry, reason: "sample" }] }));
  assert.equal(reasoned.code, 0, reasoned.err);
});

test("an entry covers its own file only", () => {
  const sources = {
    [UI]: 'fn v() { x.label("Save all"); }\n',
    "crates/app/src/other.rs": 'fn v() { x.label("Save all"); }\n',
  };
  const allow = { ...EMPTY_ALLOW, known_untranslated: [{ file: UI, literal: "Save all" }] };
  const { code, err } = check(project(sources, allow));
  assert.equal(code, 1);
  assert.match(err, /other\.rs:1: hardcoded text "Save all"/);
  assert.doesNotMatch(err, /ui\.rs:1: hardcoded/);
});

test("catalog checks still fail as before", () => {
  const root = project({ [UI]: 'fn v() { language::text(cx, "missing.key"); }\n' });
  writeFileSync(join(root, "crates/core/locales/es.json"), JSON.stringify({}));
  const { code, err } = check(root);
  assert.equal(code, 1);
  assert.match(err, /es\.json is missing `a\.b`/);
  assert.match(err, /asks for `missing\.key`/);
});

test("a clean project passes and says so", () => {
  const { code, out } = check(project({ [UI]: 'fn v() { language::text(cx, "a.b"); }\n' }));
  assert.equal(code, 0);
  assert.match(out, /Catalogs in step: 1 keys in en, es/);
});

test("a literal in each branch of an if/else or match handed to a text sink fails", () => {
  const sinks = [
    ['x.tooltip(if state.paused { "Resume" } else { "Pause" })', ["Resume", "Pause"]],
    ['x.child(if on {\n "Switch off"\n} else {\n "Switch on"\n})', ["Switch off", "Switch on"]],
    ['ui::chip(if on { "Active" } else { "Idle" }, c)', ["Active", "Idle"]],
    ['Notification::info(match s { A => "Went up", B => { "Went down" } })', ["Went up", "Went down"]],
    ['x.label(if a { "One" } else if b { "Two" } else { "Three" })', ["One", "Two", "Three"]],
  ];
  for (const [sink, literals] of sinks) {
    const { code, err } = check(project({ [UI]: `fn v() { ${sink}; }\n` }));
    assert.equal(code, 1, sink);
    for (const literal of literals) assert.match(err, new RegExp(`hardcoded text "${literal}"`), sink);
  }
});

test("a translated, non-text or listed branch literal passes", () => {
  const ok = [
    'x.tooltip(if paused { language::text(cx, "a.b") } else { language::text(cx, "a.b") })',
    'x.child(if wide { "·" } else { "42" })',
    'x.child(if a == "left" { text_one } else { text_two })',
    'x.child(match s { "x" => text_one, _ => text_two })',
    'x.child(if wide { "Gentle Shell" } else { "esc" })',
  ];
  const root = project({ [UI]: `fn v() {\n${ok.map((s) => `    ${s};`).join("\n")}\n}\n` });
  const { code, err } = check(root);
  assert.equal(code, 0, err);
});

test("branch literals in comments, strings and tests are ignored; an entry suppresses one", () => {
  const source = [
    '// x.tooltip(if a { "Resume" } else { "Pause" })',
    'fn v() { let s = "x.tooltip(if a { \\"Resume\\" } else { \\"Pause\\" })"; }',
    "#[cfg(test)]",
    'mod tests { fn t() { x.tooltip(if a { "Resume" } else { "Pause" }); } }',
  ].join("\n");
  assert.equal(check(project({ [UI]: source })).code, 0);
  const live = { [UI]: 'fn v() { x.tooltip(if a { "Resume" } else { "Pause" }); }\n' };
  const allow = { ...EMPTY_ALLOW, known_untranslated: [{ file: UI, literal: "Resume" }] };
  const { code, err } = check(project(live, allow));
  assert.equal(code, 1);
  assert.match(err, /hardcoded text "Pause"/);
  assert.doesNotMatch(err, /hardcoded text "Resume"/);
});

test("nested, guarded, if-let and multiline branch literals all fail", () => {
  const sinks = [
    ['x.child(match n { k if k > 1 => "Many", 1 => "Single", _ => "None" })', ["Many", "Single", "None"]],
    ['x.label(if a { if b { "Inner1" } else { "Inner2" } } else { "Outer" })', ["Inner1", "Inner2", "Outer"]],
    ['x.child(if let Some(n) = name { n } else { "Anonymous" })', ["Anonymous"]],
    ['x.tooltip(\n        if p {\n            "Resume"\n        } else {\n            "Pause"\n        },\n    )', ["Resume", "Pause"]],
  ];
  for (const [sink, literals] of sinks) {
    const { code, err } = check(project({ [UI]: `fn v() {\n    ${sink};\n}\n` }));
    assert.equal(code, 1, sink);
    for (const literal of literals) assert.match(err, new RegExp(`hardcoded text "${literal}"`), sink);
  }
});

test("literals in a condition, a scrutinee or a pattern are not branch text", () => {
  const ok = [
    'x.child(match s { "pat" => a, _ => b })',
    'x.child(if a { x } else if s == "cond" { y } else { z })',
    'x.child(match "scrut" { "scrut" => a, _ => b })',
  ];
  const { code, err } = check(project({ [UI]: `fn v() {\n${ok.map((s) => `    ${s};`).join("\n")}\n}\n` }));
  assert.equal(code, 0, err);
});

const scan = (sinks) => check(project({ [UI]: `fn v() {\n${sinks.map((s) => `    ${s};`).join("\n")}\n}\n` }));

test("a block in a match scrutinee or an if condition is not branch text", () => {
  const ok = [
    'x.child(match { "internal-mode" } { _ => language::text(cx, "a.b") })',
    'x.child(if f({ "internal-mode" }) { a } else { b })',
    'x.tooltip(if { "internal-mode" } == s { a } else { b })',
    'x.child(if a { x } else if f({ "internal-mode" }) { y } else { z })',
  ];
  for (const sink of ok) {
    const { code, err } = scan([sink]);
    assert.equal(code, 0, `${sink}\n${err}`);
  }
});

test("literals in else-if chains and nested blocks are still branch text", () => {
  const { code, err } = scan([
    'x.child(if a { "First" } else if b { { "Second" } } else { match n { _ => "Third" } })',
  ]);
  assert.equal(code, 1);
  for (const literal of ["First", "Second", "Third"]) assert.match(err, new RegExp(`hardcoded text "${literal}"`));
});

test("raw strings are judged alone and in branches, like ordinary ones", () => {
  const pairs = [
    ['x.tooltip(if p { "Resume" } else { "Pause" })', ["Resume", "Pause"]],
    ['x.tooltip(if p { r"Resume" } else { r#"Pause"# })', ["Resume", "Pause"]],
    ['x.child(match s { A => r"Went up", B => { r##"Went down"## } })', ["Went up", "Went down"]],
    ['x.child("Hi there")', ["Hi there"]],
    ['x.child(r"Hi there")', ["Hi there"]],
    ['x.label(r#"Say "hi" now"#)', ['Say \\\\"hi\\\\" now']],
    ['x.child(format!(r"Hi {name}"))', ["Hi \\{name\\}"]],
  ];
  for (const [sink, literals] of pairs) {
    const { code, err } = scan([sink]);
    assert.equal(code, 1, sink);
    for (const literal of literals) assert.match(err, new RegExp(`hardcoded text "${literal}"`), sink);
  }
  const quiet = scan(['x.child(r"{}")', 'x.child(match r"scrut" { _ => a })']);
  assert.equal(quiet.code, 0, quiet.err);
});

test("a generic call in a branch argument does not hide its literals", () => {
  const sinks = [
    'x.tooltip(if ready::<A, B>() { "Resume" } else { "Pause" })',
    'x.child(match state::<A, Vec<B>>(cx) { _ => "Resume", other => "Pause" })',
    'x.child(if Foo::<A, B>::ready() { "Resume" } else { "Pause" })',
  ];
  for (const sink of sinks) {
    const { code, err } = scan([sink]);
    assert.equal(code, 1, sink);
    assert.match(err, /hardcoded text "Resume"/, sink);
    assert.match(err, /hardcoded text "Pause"/, sink);
  }
});

test("comparison operators are not read as generics: the argument still ends at its comma", () => {
  const ok = scan(['x.child(if a < b { x } else { y }, c > { "second" })']);
  assert.equal(ok.code, 0, ok.err);
  const bad = scan(['x.tooltip(if a < b { "Resume" } else { "Pause" }, c > d)']);
  assert.equal(bad.code, 1);
  assert.match(bad.err, /hardcoded text "Resume"/);
  assert.match(bad.err, /hardcoded text "Pause"/);
});

test("struct patterns and block-like operands in a head do not hide the branches", () => {
  const sinks = [
    'x.tooltip(if let State::Running { .. } = s { "Running" } else { "Idle" })',
    'x.tooltip(if let Foo { a } = s { "Yes" } else { "No" })',
    'x.tooltip(if let Some(Foo { a }) = s { "Yes" } else { "No" })',
    'x.tooltip(match x { Foo { a } => "Yes", _ => "No" })',
    'x.tooltip(if match a { A => true, _ => false } { "Yes" } else { "No" })',
    'x.tooltip(if unsafe { f() } { "Yes" } else { "No" })',
    'x.tooltip(if loop { break true } { "Yes" } else { "No" })',
    'x.tooltip(if a && let Foo { b } = s { "Yes" } else { "No" })',
    'x.tooltip(if if a { b } else { c } { "Yes" } else { "No" })',
  ];
  for (const sink of sinks) {
    const { code, err } = scan([sink]);
    assert.equal(code, 1, sink);
    const literals = sink.includes("Running") ? ["Running", "Idle"] : ["Yes", "No"];
    for (const literal of literals) assert.match(err, new RegExp(`hardcoded text "${literal}"`), sink);
  }
  const ok = scan(['x.child(if let Foo { a } = { "internal-mode" } { x } else { y })']);
  assert.equal(ok.code, 0, ok.err);
});
