// Checks the members of a release payload's tarball (packaging/shell/archive.sh
// unpack) from its own headers, never from `tar -tv`'s text, whose owner and
// group fields the archive's writer chooses:
//
//   node tar-members.mjs <archive.tar.gz> < <`tar -tzf <archive>` listing>
//
// It reads the gzip'd tar itself (ustar, pax `x` headers with path, linkpath
// and size, GNU `L`/`K` long names), checks that its members are, in order,
// the ones the system's tar listed on stdin (byte for byte, but for the
// Unicode normalization of a UTF-8 name: see same()), and applies
// archive.sh's rule:
// no path the archive creates, or a link names, goes on through a symlink
// member. So no member is listed twice or under a symlink member; a symlink's
// target is relative and, read from the link's folder one step at a time,
// never leaves shell/ and may end at a symlink member (a link to a link) but
// never goes on through one; and a hard link names an earlier regular-file
// member that is not a symlink member under another spelling. Each link's
// path on disk is then the one read here.
//
// Whether a path is a symlink member is decided on its spelling folded the
// way macOS (APFS, HFS+) and Windows (NTFS) roughly compare names, on every
// OS: each component NFC-normalized and case-folded (Unicode's default
// folding, an approximation of APFS's and of NTFS's upcase table), and on top
// trailing dots and spaces dropped as Windows does. A link named `UP` or `up.`
// is then the link `up`. Linux compares bytes, so this only refuses more
// there. A member is listed twice when its path is another's where it is
// extracted: compared as bytes on Linux, folded that same way on macOS and
// Windows (process.platform), so NFC and NFD spellings, or two letter cases,
// of one path are one destination there. Out of scope: Windows 8.3 short
// names (`PROGRA~1`) and NTFS alternate data streams (`name:stream`). That
// is acceptable because this is a defence in depth on our own artifact,
// which the job that built it records by SHA-256 and archive.sh checks
// before reading anything in it, and because on Windows Git Bash's tar
// copies a symlink's target instead of making a link, so no path is written
// through one there.
//
// Exit codes, each its own and none of Node's (1 an uncaught error, 2 usage,
// 9 a bad option, 10 an internal JavaScript failure, 12 a bad debug option,
// 13 an unsettled top-level await, over 128 a signal), so that neither a crash
// nor a usage error is ever read as a verdict. archive.sh also runs this
// without NODE_OPTIONS.
//   0   every member is fine
//   64  members that break the rule: one per line on stdout, as before
//   65  the headers do not list the members tar listed: the first difference
//   66  a header this script does not read (sparse, global or Solaris pax,
//       v7, a volume label, data on a link or folder, a bad checksum, ...)
//       or a damaged gzip stream: the reason on stdout
//
// One pass, streaming: a payload holds about 30,000 members.
import { createReadStream, readFileSync } from "node:fs";
import { createGunzip } from "node:zlib";

const BAD = 64;
const MISMATCH = 65;
const UNREADABLE = 66;

class Unreadable extends Error {}

if (process.argv.length !== 3) {
  process.stderr.write("usage: node tar-members.mjs <archive.tar.gz> < <tar -tzf listing>\n");
  process.exit(2);
}

// ---- reading the tarball ----

const file = createReadStream(process.argv[2]);
const stream = file.pipe(createGunzip());
file.on("error", (error) => stream.destroy(error));
const chunks = stream[Symbol.asyncIterator]();
let chunk = Buffer.alloc(0);
let offset = 0;

async function more() {
  const next = await chunks.next();
  if (next.done) return false;
  chunk = next.value;
  offset = 0;
  return true;
}

// <n> bytes, or null at the end of the stream.
async function read(n) {
  const parts = [];
  let got = 0;
  while (got < n) {
    if (offset >= chunk.length && !(await more())) return null;
    const take = Math.min(n - got, chunk.length - offset);
    parts.push(chunk.subarray(offset, offset + take));
    offset += take;
    got += take;
  }
  return parts.length === 1 ? parts[0] : Buffer.concat(parts);
}

async function skip(n) {
  while (n > 0) {
    if (offset >= chunk.length && !(await more())) throw new Unreadable("the archive ends inside a member's data");
    const take = Math.min(n, chunk.length - offset);
    offset += take;
    n -= take;
  }
}

const padded = (size) => size + ((512 - (size % 512)) % 512);

// A NUL-terminated field, as the raw bytes (latin1: one char per byte).
function text(header, at, size) {
  const field = header.subarray(at, at + size);
  const end = field.indexOf(0);
  return field.subarray(0, end < 0 ? size : end).toString("latin1");
}

function number(header, at, size, what) {
  const field = header.subarray(at, at + size);
  if (field[0] & 0x80) {
    if (field[0] !== 0x80) throw new Unreadable(`a negative ${what}`);
    let value = 0;
    for (let i = 1; i < size; i++) value = value * 256 + field[i];
    if (!Number.isSafeInteger(value)) throw new Unreadable(`a ${what} too large`);
    return value;
  }
  const digits = field.toString("latin1").replace(/[\0 ]+$/, "").replace(/^ +/, "");
  if (digits === "") return 0;
  if (!/^[0-7]+$/.test(digits)) throw new Unreadable(`a ${what} that is not octal: ${JSON.stringify(digits)}`);
  return parseInt(digits, 8);
}

function checksumOk(header) {
  const stored = number(header, 148, 8, "checksum");
  let unsigned = 0;
  let signed = 0;
  for (let i = 0; i < 512; i++) {
    const byte = i >= 148 && i < 156 ? 0x20 : header[i];
    unsigned += byte;
    signed += byte > 127 ? byte - 256 : byte;
  }
  return stored === unsigned || stored === signed;
}

// pax records: "<length> <key>=<value>\n".
function pax(data) {
  const fields = {};
  let at = 0;
  while (at < data.length) {
    const space = data.indexOf(0x20, at);
    const length = space < 0 ? NaN : Number(data.subarray(at, space).toString("latin1"));
    if (!Number.isSafeInteger(length) || length <= space - at + 1 || at + length > data.length || data[at + length - 1] !== 0x0a) {
      throw new Unreadable("a malformed pax record");
    }
    const record = data.subarray(space + 1, at + length - 1).toString("latin1");
    const equals = record.indexOf("=");
    if (equals <= 0) throw new Unreadable("a malformed pax record");
    const key = record.slice(0, equals);
    const value = record.slice(equals + 1);
    if (key.startsWith("GNU.sparse.")) throw new Unreadable("a sparse member");
    if (key === "path" || key === "linkpath" || key === "size") {
      if (key in fields) throw new Unreadable(`a pax header with ${key} twice`);
      if (value === "") throw new Unreadable(`a pax header with an empty ${key}`);
      fields[key] = value;
    }
    at += length;
  }
  return fields;
}

const KINDS = { "0": "-", "\0": "-", "1": "h", "2": "l", "5": "d", "3": "c", "4": "b", "6": "p", "7": "C" };

// The members in order: { name, kind, link }.
async function members() {
  const found = [];
  let extended = null; // the pending pax fields
  let longName = null;
  let longLink = null;
  for (;;) {
    const header = await read(512);
    if (header === null) throw new Unreadable("the archive ends without its end-of-archive blocks");
    if (header.every((byte) => byte === 0)) {
      if (extended || longName !== null || longLink !== null) throw new Unreadable("an extended header with no member after it");
      // Nothing but zeros may follow, to the last byte (a final partial
      // block included): tar stops reading here.
      do {
        if (!chunk.subarray(offset).every((byte) => byte === 0)) throw new Unreadable("data after the end-of-archive block");
        offset = chunk.length;
      } while (await more());
      return found;
    }
    if (!checksumOk(header)) throw new Unreadable(`a header with a bad checksum after ${found.length} members`);
    const magic = header.subarray(257, 265).toString("latin1");
    const posix = magic.startsWith("ustar\0");
    if (!posix && magic !== "ustar  \0") throw new Unreadable("a header that is neither ustar nor GNU (v7)");
    const type = String.fromCharCode(header[156]);
    let size = number(header, 124, 12, "size");
    if (type === "x" || type === "L" || type === "K") {
      if (size > 1 << 20) throw new Unreadable("an extended header over 1 MiB");
      const data = await read(padded(size));
      if (data === null) throw new Unreadable("the archive ends inside an extended header");
      const body = data.subarray(0, size);
      if (type === "x") {
        if (extended) throw new Unreadable("two pax headers for one member");
        extended = pax(body);
      } else {
        const end = body.indexOf(0);
        const value = body.subarray(0, end < 0 ? size : end).toString("latin1");
        if (type === "L") {
          if (longName !== null) throw new Unreadable("two long names for one member");
          longName = value;
        } else {
          if (longLink !== null) throw new Unreadable("two long link names for one member");
          longLink = value;
        }
      }
      continue;
    }
    if (!(type in KINDS)) throw new Unreadable(`a header of type ${JSON.stringify(type)}`);
    if ((extended?.path !== undefined && longName !== null) || (extended?.linkpath !== undefined && longLink !== null)) {
      throw new Unreadable("a member named by both a pax header and a GNU long name");
    }
    let name = text(header, 0, 100);
    const prefix = posix ? text(header, 345, 155) : "";
    if (prefix !== "") name = `${prefix}/${name}`;
    name = extended?.path ?? longName ?? name;
    const link = extended?.linkpath ?? longLink ?? text(header, 157, 100);
    if (extended?.size !== undefined) {
      if (!/^[0-9]+$/.test(extended.size)) throw new Unreadable("a pax size that is not a number");
      size = Number(extended.size);
    }
    extended = null;
    longName = null;
    longLink = null;
    let kind = KINDS[type];
    // v7 and GNU tar read a file named `x/` as a folder: refuse the doubt.
    if (kind === "-" && name.endsWith("/")) kind = "0/";
    if (kind !== "-" && size !== 0) throw new Unreadable(`${name} carries data but is not a regular file`);
    if (kind === "-") await skip(padded(size));
    found.push({ name, kind, link: kind === "h" || kind === "l" ? link : "" });
  }
}

// ---- tar's own listing ----

// One line of `tar -t`, its escapes (GNU tar's and bsdtar's: `\\`, `\ooo`,
// `\n`...) read back into bytes.
function unescape(line) {
  const simple = { a: 7, b: 8, f: 12, n: 10, r: 13, t: 9, v: 11, "\\": 92 };
  const bytes = [];
  for (let i = 0; i < line.length; i++) {
    const byte = line[i];
    if (byte !== 0x5c || i + 1 >= line.length) {
      bytes.push(byte);
      continue;
    }
    const next = String.fromCharCode(line[i + 1]);
    const octal = line.subarray(i + 1, i + 4).toString("latin1");
    if (/^[0-7]{3}$/.test(octal)) {
      bytes.push(parseInt(octal, 8) & 0xff);
      i += 3;
    } else if (next in simple) {
      bytes.push(simple[next]);
      i += 1;
    } else {
      bytes.push(byte);
    }
  }
  return Buffer.from(bytes).toString("latin1");
}

function listing() {
  const input = readFileSync(0);
  const lines = [];
  let start = 0;
  for (let i = 0; i <= input.length; i++) {
    if (i === input.length || input[i] === 0x0a) {
      let line = input.subarray(start, i);
      if (line.length && line[line.length - 1] === 0x0d) line = line.subarray(0, -1);
      if (i < input.length || line.length) lines.push(unescape(line));
      start = i + 1;
    }
  }
  return lines;
}

// ---- the rule ----

function norm(path) {
  return path.split("/").filter((part) => part !== "" && part !== ".").join("/");
}

// A path as macOS and Windows compare it (see the top).
function key(path) {
  return path
    .split("/")
    .map((part) => {
      if (part === "." || part === "..") return part;
      const folded = Buffer.from(part, "latin1")
        .toString("utf8")
        .normalize("NFD")
        .toUpperCase()
        .toLowerCase()
        .normalize("NFC");
      return folded.replace(/[. ]+$/, "") || folded;
    })
    .join("/");
}

// Control characters, and the backslash Windows (and Git Bash's tar) reads as
// a separator.
const unsafe = (path) => /[\0-\x1f\x7f\\]/.test(path);

// Where a path is extracted: its bytes on Linux, as macOS and Windows
// compare names elsewhere.
const destination = process.platform === "darwin" || process.platform === "win32" ? key : (path) => path;

function check(found) {
  const bad = [];
  const raw = found.map(({ name }) => name.replace(/\/+$/, ""));
  const member = raw.map(norm);
  // Exact spellings, for hard links; destinations, for members listed twice.
  const first = new Map();
  const destinations = new Set();
  const twice = new Set();
  const symlink = new Set();
  found.forEach(({ kind }, i) => {
    if (!first.has(member[i])) first.set(member[i], i);
    const at = destination(member[i]);
    if (destinations.has(at)) twice.add(i);
    else destinations.add(at);
    if (kind === "l") symlink.add(key(member[i]));
  });
  // Whether target, read from the folder of member, stays inside shell/ at
  // every step without going on through a symlink member.
  const inside = (path, target) => {
    if (target === "" || target.startsWith("/") || unsafe(target) || /^[A-Za-z]:/.test(target)) return false;
    const stack = path.split("/");
    let depth = stack.length - 1;
    const parts = target.split("/");
    for (let i = 0; i < parts.length; i++) {
      if (parts[i] === "" || parts[i] === ".") continue;
      if (parts[i] === "..") {
        if (depth <= 1) return false;
        depth--;
        continue;
      }
      stack[depth++] = parts[i];
      if (i < parts.length - 1 && symlink.has(key(stack.slice(0, depth).join("/")))) return false;
    }
    return stack[0] === "shell";
  };
  found.forEach(({ kind, link }, i) => {
    const name = raw[i];
    if (twice.has(i)) return bad.push(`${name} (listed twice)`);
    if (unsafe(name)) return bad.push(`${JSON.stringify(name).slice(1, -1)} (a control character or backslash in its name)`);
    const parts = member[i].split("/");
    let path = parts[0];
    for (let j = 1; j < parts.length; j++) {
      if (symlink.has(key(path))) return bad.push(`${name} (under the link ${path})`);
      path = `${path}/${parts[j]}`;
    }
    // shell itself is a folder, never a link others would be written through.
    if (member[i] === "shell" && kind !== "d") return bad.push(`shell (type ${kind})`);
    if (kind === "-" || kind === "d") return;
    if (kind === "l") {
      if (!inside(member[i], link)) bad.push(`${name} -> ${link}`);
    } else if (kind === "h") {
      const to = norm(link);
      const at = first.get(to);
      if (link === "" || link.startsWith("/") || unsafe(link) || at === undefined || at >= i || found[at].kind !== "-" || symlink.has(key(to))) {
        bad.push(`${name} link to ${link}`);
      }
    } else {
      bad.push(`${name} (type ${kind})`);
    }
  });
  return bad;
}

// ---- headers against tar's listing ----

// A name's text when its bytes are valid UTF-8, else null.
function utf8(name) {
  const bytes = Buffer.from(name, "latin1");
  const decoded = bytes.toString("utf8");
  return Buffer.from(decoded, "utf8").equals(bytes) ? decoded : null;
}

// Whether the headers' name and tar's listed one name the same member: the
// same bytes, or two valid UTF-8 spellings that are canonically equivalent
// (the same NFC). bsdtar on macOS lists a name in another normalization than
// its header holds: libarchive's string conversions there turn the UTF-8 it
// reads from an archive into NFD (archive_string.c, the __APPLE__ branch of
// its conversion setup), whatever the header says. Canonical equivalence
// never turns a `/` or a `.` into anything else, nor anything else into
// them, so the listing archive.sh checks for shell/ and `..` stays the one
// the headers hold; names that are not UTF-8 are compared as bytes.
function same(header, listed) {
  if (header === listed) return true;
  const a = utf8(header);
  const b = utf8(listed);
  return a !== null && b !== null && a.normalize("NFC") === b.normalize("NFC");
}

// A name for the mismatch message: JSON, every character past ASCII as a
// \u escape (of its UTF-8 text, or of each byte when it is not UTF-8), so
// that two normalizations of one name never print alike.
function shown(name) {
  const json = JSON.stringify(utf8(name) ?? name);
  return json.replace(/[\u007f-\uffff]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`);
}

// ---- main ----

const out = (lines) => process.stdout.write(Buffer.from(lines.map((line) => `${line}\n`).join(""), "latin1"));

// Exit codes go through process.exitCode, never process.exit(), so stdout
// is flushed first wherever it is a pipe.
async function main() {
  let found;
  try {
    found = await members();
  } catch (error) {
    if (!(error instanceof Unreadable) && !String(error?.code ?? "").startsWith("Z_")) throw error;
    out([error.message]);
    return UNREADABLE;
  }
  const listed = listing();
  const strip = (name) => name.replace(/\/+$/, "");
  for (let i = 0; i < Math.max(found.length, listed.length); i++) {
    if (i >= found.length || i >= listed.length || !same(strip(found[i].name), strip(listed[i]))) {
      const ours = i < found.length ? shown(found[i].name) : '"(nothing)"';
      const tars = i < listed.length ? shown(listed[i]) : '"(nothing)"';
      out([`member ${i + 1}: the headers say ${ours}, tar listed ${tars}`]);
      return MISMATCH;
    }
  }
  const bad = check(found);
  if (bad.length) {
    out(bad);
    return BAD;
  }
  return 0;
}

process.exitCode = await main();
