// Fixed, bounded filesystem operations. Requests are JSON over stdin,
// never interpolated into a shell. Paths are relative to the remote project.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const MAX = 512 * 1024;
const MAX_REQUEST = 8 * 1024 * 1024;
const chunks = [];
let length = 0;
process.stdin.on('data', chunk => {
  length += chunk.length;
  if (length > MAX_REQUEST) { process.exit(2); }
  chunks.push(chunk);
});
process.stdin.on('end', () => {
  try {
    const {root, request: q} = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    if (typeof root !== 'string' || !path.isAbsolute(root)) throw Error('Invalid project root');
    const base = fs.realpathSync(root);
    if (!fs.statSync(base).isDirectory()) throw Error('Project root is not a directory');
    function segments(rel) {
      if (typeof rel !== 'string' || /[\x00-\x1f\\:]/.test(rel) || path.isAbsolute(rel)) throw Error('Invalid relative path');
      if (rel === '') return [];
      const parts = rel.split('/');
      if (parts.some(p => !p || p === '.' || p === '..' || p.toLowerCase() === '.git' || (process.platform === 'win32' && /[. ]$/.test(p)))) throw Error('Invalid project path');
      return parts;
    }
    function locate(rel, missing = false) {
      const parts = segments(rel);
      let current = base;
      for (let i = 0; i < parts.length; i++) {
        current = path.join(current, parts[i]);
        let st;
        try { st = fs.lstatSync(current); } catch(e) {
          if (missing && i === parts.length - 1 && e.code === 'ENOENT') return current;
          throw e;
        }
        if (st.isSymbolicLink()) throw Error('Symbolic links are not supported by remote Files');
        if (i < parts.length - 1 && !st.isDirectory()) throw Error('Invalid parent directory');
      }
      const resolved = fs.realpathSync(current);
      const relative = path.relative(base, resolved);
      if (relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative)) throw Error('Path is outside project');
      return resolved;
    }
    function nonroot(rel) { if (!segments(rel).length) throw Error('Cannot modify the project root'); }
    function revision(bytes) { return crypto.createHash('sha256').update(bytes).digest('hex'); }
    function read(rel) {
      const p = locate(rel); const st = fs.lstatSync(p);
      if (!st.isFile() || st.size > MAX) throw Error('Only text files up to 512 KiB are supported');
      const bytes = fs.readFileSync(p);
      if (bytes.length > MAX || bytes.includes(0)) throw Error('Binary or oversized file');
      const text = new TextDecoder('utf-8', {fatal:true, ignoreBOM:true}).decode(bytes);
      return {text, revision:revision(bytes)};
    }
    let data;
    switch (q.op) {
      case 'list': {
        const p = locate(q.path);
        if (!fs.statSync(p).isDirectory()) throw Error('Not a directory');
        const entries = fs.readdirSync(p,{withFileTypes:true}).filter(e => {
          try { segments(e.name); } catch { return false; }
          return (e.isFile() || e.isDirectory()) && !e.isSymbolicLink();
        }).sort((a,b) => Number(b.isDirectory())-Number(a.isDirectory()) || a.name.localeCompare(b.name));
        data = {entries:entries.slice(0,2000).map(e=>({name:e.name,directory:e.isDirectory()})),truncated:entries.length>2000}; break;
      }
      case 'read': data=read(q.path); break;
      case 'write': {
        nonroot(q.path);
        if (typeof q.text !== 'string' || Buffer.byteLength(q.text)>MAX || q.text.includes('\0')) throw Error('Invalid or oversized text');
        const p=locate(q.path);
        if (read(q.path).revision !== q.revision) throw Error('File changed remotely. Reopen it before saving; your buffer has been retained.');
        const tmp=path.join(path.dirname(p), '.gentle-write-'+crypto.randomBytes(16).toString('hex'));
        try {
          fs.writeFileSync(tmp,q.text,{flag:'wx',mode:fs.statSync(p).mode & 0o777});
          if (read(q.path).revision !== q.revision) throw Error('File changed remotely during save');
          fs.renameSync(tmp,p);
        } finally { try { fs.unlinkSync(tmp); } catch(e) { if(e.code!=='ENOENT') throw e; } }
        data={revision:revision(Buffer.from(q.text))}; break;
      }
      case 'create': {
        nonroot(q.path);
        const p=locate(q.path,true);
        if(q.directory) fs.mkdirSync(p); else fs.closeSync(fs.openSync(p,'wx'));
        data={}; break;
      }
      case 'rename': {
        nonroot(q.path); nonroot(q.to);
        const from=locate(q.path), to=locate(q.to,true);
        if(fs.existsSync(to)) throw Error('Destination already exists');
        fs.renameSync(from,to); data={}; break;
      }
      case 'delete': {
        nonroot(q.path); const p=locate(q.path);
        const st=fs.lstatSync(p);
        if(st.isDirectory()) fs.rmdirSync(p); else if(st.isFile()) fs.unlinkSync(p); else throw Error('Unsupported file type');
        data={}; break;
      }
      default: throw Error('Unsupported filesystem operation');
    }
    process.stdout.write(JSON.stringify({data}));
  } catch(e) { process.stdout.write(JSON.stringify({error:String(e.message || e)})); }
});
