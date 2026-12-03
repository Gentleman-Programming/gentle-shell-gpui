# Windows: deploy the pinned, dependency-free Pi extension without npm.
$ErrorActionPreference='Stop'
$env:GIT_TERMINAL_PROMPT='0'
function Assert-NoReparse($p) {
    if (Test-Path -LiteralPath $p) {
        if ((Get-Item -LiteralPath $p -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { exit 23 }
    }
}
$local=[Environment]::GetFolderPath('LocalApplicationData')
$roaming=[Environment]::GetFolderPath('ApplicationData')
$root=Join-Path $local 'gentle-shell\install'
$bin=Join-Path $root 'bin\gentle-shell.cmd'
$alias=Join-Path $local 'Microsoft\WindowsApps\gentle-shell.cmd'
$c=(Get-Command gentle-shell -ErrorAction Stop).Source
if ($c -eq $alias) {
    if ((Get-Content -LiteralPath $alias -Raw).Trim() -notmatch ('(?is)^@echo off\s+call "'+[regex]::Escape($bin)+'" %\*$')) { exit 21 }
    $c=$bin
}
if ($c -eq $bin) {
    Assert-NoReparse $root
    if (!(Test-Path -LiteralPath (Join-Path $root 'manifest.json') -PathType Leaf) -or
        !(Test-Path -LiteralPath (Join-Path $root 'prefix\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js') -PathType Leaf) -or
        !(Test-Path -LiteralPath (Join-Path $root 'prefix\node_modules\gentle-pi\bin\gentle-shell.mjs') -PathType Leaf)) { exit 22 }
    $agent=Join-Path $root 'agent'
} elseif ($c -and (Split-Path $c) -eq (Join-Path $roaming 'npm') -and !$env:GENTLE_PI_AGENT_HOME -and !$env:PI_CODING_AGENT_DIR) {
    $agent=Join-Path ([Environment]::GetFolderPath('UserProfile')) '.gentle-shell\agent'
    Assert-NoReparse (Split-Path $agent)
} else { exit 21 }
Assert-NoReparse $agent
if (!(Test-Path -LiteralPath $agent -PathType Container)) { exit 21 }
$ext=Join-Path $agent 'extensions'
Assert-NoReparse $ext
$target=Join-Path $ext 'gentle-session-bridge'
Assert-NoReparse $target
$marker='.desktop-bridge-bundle'
function Valid-Path($p) { $p -cmatch '^(package\.json|src/[A-Za-z0-9_-]+\.(ts|mjs))$' }
function Hash-Bytes($bytes) { $sha=[Security.Cryptography.SHA256]::Create(); try { ([BitConverter]::ToString($sha.ComputeHash($bytes))).Replace('-','').ToLowerInvariant() } finally { $sha.Dispose() } }
function Verify-Bundle($r) {
    Assert-NoReparse $r
    Assert-NoReparse (Join-Path $r 'src')
    $m=Join-Path $r $marker
    Assert-NoReparse $m
    if (!(Test-Path -LiteralPath $m -PathType Leaf) -or (Get-Item -LiteralPath $m).Length -gt 32768) { exit 23 }
    $lines=@(Get-Content -LiteralPath $m)
    if ($lines.Count -lt 2 -or $lines.Count -gt 129 -or $lines[0] -cnotmatch '^[a-f0-9]{40}$') { exit 23 }
    $seen=@{}
    foreach ($line in $lines[1..($lines.Count-1)]) {
        if ($line -cnotmatch '^([a-f0-9]{64})  (.+)$') { exit 23 }
        $expected=$Matches[1]; $rel=$Matches[2]
        if (!(Valid-Path $rel) -or $seen.ContainsKey($rel)) { exit 23 }
        $seen[$rel]=$true; $f=Join-Path $r $rel
        Assert-NoReparse $f
        if (!(Test-Path -LiteralPath $f -PathType Leaf) -or (Get-Item -LiteralPath $f).Length -gt 1048576 -or (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant() -cne $expected) { exit 23 }
    }
    foreach($rel in @('package.json','src/index.ts','src/cli.ts')) { if (!$seen.ContainsKey($rel)) { exit 23 } }
    foreach($f in Get-ChildItem -LiteralPath $r -Force) { if (@($marker,'src','package.json') -cnotcontains $f.Name) { exit 23 } }
    foreach($f in Get-ChildItem -LiteralPath (Join-Path $r 'src') -Force) { if (!$seen.ContainsKey(('src/'+$f.Name))) { exit 23 } }
}
$utf8=[Text.UTF8Encoding]::new($false)
if ($bundle.revision -cnotmatch '^[a-f0-9]{40}$' -or @($bundle.files).Count -gt 128) { exit 24 }
$seen=@{}
foreach($f in $bundle.files) {
    if (!(Valid-Path $f.path) -or $seen.ContainsKey($f.path) -or $f.contents -isnot [string]) { exit 24 }
    $bytes=$utf8.GetBytes($f.contents)
    if ($bytes.Length -gt 1048576 -or (Hash-Bytes $bytes) -cne $f.sha256) { exit 24 }
    $seen[$f.path]=$true
}
foreach($rel in @('package.json','src/index.ts','src/cli.ts')) { if (!$seen.ContainsKey($rel)) { exit 24 } }
$p=($bundle.files | Where-Object {$_.path -ceq 'package.json'}).contents | ConvertFrom-Json
if ($p.name -ne 'gentle-session-bridge' -or $p.dependencies -or $p.optionalDependencies -or $p.pi.extensions -notcontains './src/index.ts') { exit 24 }
$s=Join-Path $agent 'settings.json'
Assert-NoReparse $s
if (Test-Path -LiteralPath $s) {
    $j=Get-Content -LiteralPath $s -Raw | ConvertFrom-Json
    if ((ConvertTo-Json -InputObject @($j.packages,$j.extensions) -Depth 20 -Compress) -match 'gentle-session-bridge') { exit 23 }
}
if (Test-Path -LiteralPath (Join-Path $agent 'git\github.com\javijec\gentle-session-bridge')) { exit 23 }
function Verify-Existing {
    if (!(Test-Path -LiteralPath $target)) { return }
    Assert-NoReparse $target
    if (Test-Path -LiteralPath (Join-Path $target $marker)) { Verify-Bundle $target; return }
    # Permit migration only from the previous Desktop-managed, clean Git installation.
    $m=Join-Path $target '.desktop-bridge'
    Assert-NoReparse $m
    if (!(Test-Path -LiteralPath $m -PathType Leaf) -or (Get-Content -LiteralPath $m -Raw).Trim() -notmatch '^[0-9a-fA-F]{40}$') { exit 23 }
    $git=(Get-Command git.exe -CommandType Application).Source
    $head=(& $git -C $target rev-parse HEAD | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $head -ne (Get-Content -LiteralPath $m -Raw).Trim()) { exit 23 }
    $dirty=@(& $git -C $target -c core.fsmonitor=false status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0 -or @($dirty | Where-Object { $_ -ne '?? .desktop-bridge' }).Count -gt 0) { exit 23 }
}
Verify-Existing
$id=[guid]::NewGuid().ToString('N')
$stage=Join-Path $agent ('.bridge-stage-'+$id)
$backup=Join-Path $agent ('.bridge-backup-'+$id)
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    New-Item -ItemType Directory -Path (Join-Path $stage 'src') | Out-Null
    foreach($f in $bundle.files) { [IO.File]::WriteAllText((Join-Path $stage $f.path),$f.contents,$utf8) }
    $lines=@($bundle.revision)+@($bundle.files | ForEach-Object { $_.sha256+'  '+$_.path })
    [IO.File]::WriteAllLines((Join-Path $stage $marker),[string[]]$lines,$utf8)
    Verify-Bundle $stage
    if (!(Test-Path -LiteralPath $ext)) { New-Item -ItemType Directory -Path $ext | Out-Null }
    Assert-NoReparse $ext
    Verify-Existing
    if (Test-Path -LiteralPath $target) { [IO.Directory]::Move($target,$backup) }
    try { [IO.Directory]::Move($stage,$target) }
    catch { if (Test-Path -LiteralPath $backup) { [IO.Directory]::Move($backup,$target) }; throw }
} finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
exit 0
