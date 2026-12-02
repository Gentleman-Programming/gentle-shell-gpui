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
$marker='.desktop-bridge'
$git=(Get-Command git.exe -CommandType Application).Source
if (Test-Path -LiteralPath $target) {
    $m=Join-Path $target $marker
    Assert-NoReparse $m
    if (!(Test-Path -LiteralPath $m -PathType Leaf) -or (Get-Content -LiteralPath $m -Raw).Trim() -notmatch '^[0-9a-fA-F]{40}
$s=Join-Path $agent 'settings.json'
Assert-NoReparse $s
if (Test-Path -LiteralPath $s) {
    $j=Get-Content -LiteralPath $s -Raw | ConvertFrom-Json
    if ((ConvertTo-Json -InputObject @($j.packages,$j.extensions) -Depth 20 -Compress) -match 'gentle-session-bridge') { exit 23 }
}
$id=[guid]::NewGuid().ToString('N')
$stage=Join-Path $agent ('.bridge-stage-'+$id)
$backup=Join-Path $agent ('.bridge-backup-'+$id)
$at=$source.LastIndexOf('@')
$url=$source.Substring(4,$at-4)
$sha=$source.Substring($at+1)
if (!$url.StartsWith('git@')) { $url='https://'+$url }
function Invoke-BridgeGit { & $git -C $stage @args; if ($LASTEXITCODE -ne 0) { throw 'Git failed' } }
New-Item -ItemType Directory -Path $stage | Out-Null
Invoke-BridgeGit init --template=
Invoke-BridgeGit remote add origin $url
Invoke-BridgeGit fetch --depth=1 origin $sha
Invoke-BridgeGit -c core.hooksPath=NUL checkout --detach FETCH_HEAD
if ((Invoke-BridgeGit rev-parse HEAD) -ne $sha) { exit 24 }
$p=Get-Content -LiteralPath (Join-Path $stage 'package.json') -Raw | ConvertFrom-Json
if ($p.name -ne 'gentle-session-bridge' -or $p.dependencies -or $p.optionalDependencies -or
    $p.pi.extensions -notcontains './src/index.ts' -or !(Test-Path -LiteralPath (Join-Path $stage 'src/cli.ts') -PathType Leaf) -or
    !(Test-Path -LiteralPath (Join-Path $stage 'src/index.ts') -PathType Leaf)) { exit 24 }
Set-Content -LiteralPath (Join-Path $stage $marker) -Value $sha
if (!(Test-Path -LiteralPath $ext)) { New-Item -ItemType Directory -Path $ext | Out-Null }
if (Test-Path -LiteralPath $target) { [IO.Directory]::Move($target,$backup) }
try { [IO.Directory]::Move($stage,$target) }
catch { if (Test-Path -LiteralPath $backup) { [IO.Directory]::Move($backup,$target) }; throw }
exit 0
) { exit 23 }
    $head=(& $git -C $target rev-parse HEAD | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $head -ne (Get-Content -LiteralPath $m -Raw).Trim()) { exit 23 }
    $dirty=@(& $git -C $target -c core.fsmonitor=false status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0 -or @($dirty | Where-Object { $_ -ne '?? .desktop-bridge' }).Count -gt 0) { exit 23 }
}
$s=Join-Path $agent 'settings.json'
Assert-NoReparse $s
if (Test-Path -LiteralPath $s) {
    $j=Get-Content -LiteralPath $s -Raw | ConvertFrom-Json
    if ((ConvertTo-Json -InputObject @($j.packages,$j.extensions) -Depth 20 -Compress) -match 'gentle-session-bridge') { exit 23 }
}
$id=[guid]::NewGuid().ToString('N')
$stage=Join-Path $agent ('.bridge-stage-'+$id)
$backup=Join-Path $agent ('.bridge-backup-'+$id)
$git=(Get-Command git.exe -CommandType Application).Source
$at=$source.LastIndexOf('@')
$url=$source.Substring(4,$at-4)
$sha=$source.Substring($at+1)
if (!$url.StartsWith('git@')) { $url='https://'+$url }
function Invoke-BridgeGit { & $git -C $stage @args; if ($LASTEXITCODE -ne 0) { throw 'Git failed' } }
New-Item -ItemType Directory -Path $stage | Out-Null
Invoke-BridgeGit init --template=
Invoke-BridgeGit remote add origin $url
Invoke-BridgeGit fetch --depth=1 origin $sha
Invoke-BridgeGit -c core.hooksPath=NUL checkout --detach FETCH_HEAD
if ((Invoke-BridgeGit rev-parse HEAD) -ne $sha) { exit 24 }
$p=Get-Content -LiteralPath (Join-Path $stage 'package.json') -Raw | ConvertFrom-Json
if ($p.name -ne 'gentle-session-bridge' -or $p.dependencies -or $p.optionalDependencies -or
    $p.pi.extensions -notcontains './src/index.ts' -or !(Test-Path -LiteralPath (Join-Path $stage 'src/cli.ts') -PathType Leaf) -or
    !(Test-Path -LiteralPath (Join-Path $stage 'src/index.ts') -PathType Leaf)) { exit 24 }
Set-Content -LiteralPath (Join-Path $stage $marker) -Value $sha
if (!(Test-Path -LiteralPath $ext)) { New-Item -ItemType Directory -Path $ext | Out-Null }
if (Test-Path -LiteralPath $target) { [IO.Directory]::Move($target,$backup) }
try { [IO.Directory]::Move($stage,$target) }
catch { if (Test-Path -LiteralPath $backup) { [IO.Directory]::Move($backup,$target) }; throw }
exit 0
