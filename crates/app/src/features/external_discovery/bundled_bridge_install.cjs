// Runs under the target's Node, with a fixed Desktop-supplied payload.
// No registry, credentials, project files or settings are modified.
"use strict";
const fs = require("node:fs"), path = require("node:path"), os = require("node:os");
const { createHash, randomUUID } = require("node:crypto");
const { spawnSync } = require("node:child_process");
const marker = ".desktop-bridge-bundle";
const packageName = "gentle-session-bridge";
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const fail = code => { process.exitCode = code; throw new Error("Bridge installation refused (" + code + ")"); };
const stat = p => { try { return fs.lstatSync(p); } catch (e) { if (e.code === "ENOENT") return null; throw e; } };
function safe(p, directory) {
  const s = stat(p);
  if (!s || s.isSymbolicLink() || s.uid !== process.getuid() || (s.mode & 0o022) !== 0 ||
      (directory ? !s.isDirectory() : !s.isFile())) fail(23);
  return s;
}
const validPath = p => typeof p === "string" && /^(package\.json|src\/[A-Za-z0-9_-]+\.(ts|mjs))$/.test(p);
const validRev = r => typeof r === "string" && /^[a-f0-9]{40}$/.test(r);
function verify(root) {
  safe(root,true);
  safe(path.join(root,"src"),true);
  const file=path.join(root,marker);
  if(safe(file,false).size>32768) fail(23);
  const [revision,...lines]=fs.readFileSync(file,"utf8").trimEnd().split("\n");
  if(!validRev(revision)||!lines.length||lines.length>128) fail(23);
  const expected=new Set();
  for(const line of lines){
    const m=/^([a-f0-9]{64})  (.+)$/.exec(line);
    if(!m||!validPath(m[2])||expected.has(m[2]))fail(23);
    expected.add(m[2]);
    const p=path.join(root,m[2]);
    if(safe(p,false).size>1024*1024||hash(fs.readFileSync(p))!==m[1])fail(23);
  }
  for(const p of ["package.json","src/index.ts","src/cli.ts"])if(!expected.has(p))fail(23);
  if(fs.readdirSync(root).some(p=>![marker,"src","package.json"].includes(p))||
     fs.readdirSync(path.join(root,"src")).some(p=>!expected.has("src/"+p)))fail(23);
  return revision;
}
if(Number(process.versions.node.split(".")[0])<24)fail(22);
if(!validRev(bundle.revision)||!Array.isArray(bundle.files)||bundle.files.length>128)fail(24);
const seen=new Set();
for(const f of bundle.files){
  if(!validPath(f.path)||seen.has(f.path)||typeof f.contents!=="string"||
      Buffer.byteLength(f.contents)>1024*1024||hash(Buffer.from(f.contents))!==f.sha256)fail(24);
  seen.add(f.path);
}
for(const p of ["package.json","src/index.ts","src/cli.ts"])if(!seen.has(p))fail(24);
const pkg=JSON.parse(bundle.files.find(f=>f.path==="package.json").contents);
if(pkg.name!==packageName||pkg.dependencies||pkg.optionalDependencies||!pkg.pi?.extensions?.includes("./src/index.ts"))fail(24);
// Known Gentle Shell layouts only. Refuse ambiguous or custom setups instead of guessing.
const home=os.userInfo().homedir;
const candidates=[path.join(home,".gentle-shell","agent"),path.join(home,".local/share/gentle-shell/install/agent"),path.join(home,".local/share/gentle-shell/agent")];
const configured=process.env.GENTLE_PI_AGENT_HOME||process.env.PI_CODING_AGENT_DIR;
if(configured&&!candidates.includes(path.resolve(configured)))fail(21);
const roots=candidates.filter(p=>stat(p));
if(roots.length!==1||configured&&path.resolve(configured)!==roots[0])fail(21);
const agent=roots[0];safe(agent,true);
const ext=path.join(agent,"extensions"),target=path.join(ext,packageName);
if(stat(ext))safe(ext,true);
const settings=path.join(agent,"settings.json");
if(stat(settings)){
  if(safe(settings,false).size>1024*1024)fail(23);
  const s=JSON.parse(fs.readFileSync(settings,"utf8"));
  if(/gentle-session-bridge/i.test(JSON.stringify([s.packages,s.extensions])))fail(23);
}
if(stat(path.join(agent,"git/github.com/javijec/gentle-session-bridge")))fail(23);
if(stat(target))verify(target);
const id=randomUUID(),stage=path.join(agent,".bridge-stage-"+id),backup=path.join(agent,".bridge-backup-"+id);
fs.mkdirSync(stage,{mode:0o700});
try{
  fs.mkdirSync(path.join(stage,"src"),{mode:0o700});
  for(const f of bundle.files)fs.writeFileSync(path.join(stage,f.path),f.contents,{flag:"wx",mode:0o600});
  fs.writeFileSync(path.join(stage,marker),bundle.revision+"\n"+bundle.files.map(f=>f.sha256+"  "+f.path).join("\n")+"\n",{flag:"wx",mode:0o600});
  verify(stage);
  if(!stat(ext))fs.mkdirSync(ext,{mode:0o700});
  safe(ext,true);
  if(stat(target)){verify(target);fs.renameSync(target,backup);}
  try{fs.renameSync(stage,target);}catch(e){if(stat(backup))fs.renameSync(backup,target);throw e;}
  console.log("Installed bundled session bridge "+bundle.revision);
}catch(e){throw e;}finally{if(stat(stage))fs.rmSync(stage,{recursive:true,force:true});}
