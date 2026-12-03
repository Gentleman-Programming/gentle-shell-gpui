# Read-only bridge package inspection. Never installs or runs the extension.
$ErrorActionPreference='Stop'
$homeDir=[Environment]::GetFolderPath('UserProfile')
$local=[Environment]::GetFolderPath('LocalApplicationData')
$managedRoots=@()
$agents=@((Join-Path $local 'gentle-shell\install\agent'),(Join-Path $homeDir '.gentle-shell\agent'))
foreach ($agent in $agents) {
    $managedRoots+=Join-Path $agent 'extensions\gentle-session-bridge'
}
$roots=@($managedRoots)
foreach ($agent in $agents) {
    $roots+=Join-Path $agent 'git\github.com\javijec\gentle-session-bridge'
}
if ($registeredRoot) { $roots=@($registeredRoot) }
$found=@($roots | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'package.json') -PathType Leaf })
if ($found.Count -eq 0) { exit 43 }
if ($found.Count -ne 1) { exit 44 }
$root=$found[0]
foreach ($p in @($root,(Join-Path $root 'package.json'))) {
    if ((Get-Item -LiteralPath $p -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { exit 45 }
}
if ((Get-Item -LiteralPath (Join-Path $root 'package.json')).Length -gt 8192) { exit 46 }
try { $p=Get-Content -LiteralPath (Join-Path $root 'package.json') -Raw | ConvertFrom-Json } catch { exit 47 }
if ($p.name -ne 'gentle-session-bridge') { exit 47 }
$revision=''; $origin=''; $clean=$false
$marker=Join-Path $root '.desktop-bridge-bundle'
if (Test-Path -LiteralPath $marker) {
    try {
        $attr=(Get-Item -LiteralPath $marker -Force).Attributes
        $src=Join-Path $root 'src'
        if ($attr -band [IO.FileAttributes]::ReparsePoint -or (Get-Item -LiteralPath $marker).Length -gt 32768 -or
            ((Get-Item -LiteralPath $src -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unsafe marker' }
        $lines=@(Get-Content -LiteralPath $marker)
        if ($lines.Count -lt 2 -or $lines.Count -gt 129 -or $lines[0] -cnotmatch '^[a-f0-9]{40}
$git=Get-Command git.exe -CommandType Application -ErrorAction SilentlyContinue
if (!(Test-Path -LiteralPath $marker) -and $git -and (Test-Path -LiteralPath (Join-Path $root '.git'))) {
    $prefix=& $git.Source -C $root rev-parse --show-prefix 2>$null
    if ($LASTEXITCODE -eq 0 -and !$prefix) {
        $revision=(& $git.Source -C $root rev-parse HEAD 2>$null | Out-String).Trim()
        $origin=(& $git.Source -C $root config --get remote.origin.url 2>$null | Out-String).Trim()
        $dirty=& $git.Source -C $root -c core.fsmonitor=false status --porcelain --untracked-files=no 2>$null
        $clean=$LASTEXITCODE -eq 0 -and !$dirty
    }
}
if ($origin -notmatch '^(https://github\.com/|git@github\.com:|ssh://git@github\.com/)[A-Za-z0-9_.-]+/gentle-session-bridge(\.git)?$') { $origin='' }
[Console]::OutputEncoding=New-Object System.Text.UTF8Encoding($false)
[Console]::WriteLine((@{version=[string]$p.version;revision=[string]$revision;origin=[string]$origin;clean=[bool]$clean;managed=[bool]($managedRoots -contains $root)} | ConvertTo-Json -Compress))
) { throw 'Invalid marker' }
        $seen=@{}
        foreach ($line in $lines[1..($lines.Count-1)]) {
            if ($line -cnotmatch '^([a-f0-9]{64})  (package\.json|src/[A-Za-z0-9_-]+\.(ts|mjs))
$git=Get-Command git.exe -CommandType Application -ErrorAction SilentlyContinue
if ($git -and (Test-Path -LiteralPath (Join-Path $root '.git'))) {
    $prefix=& $git.Source -C $root rev-parse --show-prefix 2>$null
    if ($LASTEXITCODE -eq 0 -and !$prefix) {
        $revision=(& $git.Source -C $root rev-parse HEAD 2>$null | Out-String).Trim()
        $origin=(& $git.Source -C $root config --get remote.origin.url 2>$null | Out-String).Trim()
        $dirty=& $git.Source -C $root -c core.fsmonitor=false status --porcelain --untracked-files=no 2>$null
        $clean=$LASTEXITCODE -eq 0 -and !$dirty
    }
}
if ($origin -notmatch '^(https://github\.com/|git@github\.com:|ssh://git@github\.com/)[A-Za-z0-9_.-]+/gentle-session-bridge(\.git)?$') { $origin='' }
[Console]::OutputEncoding=New-Object System.Text.UTF8Encoding($false)
[Console]::WriteLine((@{version=[string]$p.version;revision=[string]$revision;origin=[string]$origin;clean=[bool]$clean;managed=[bool]($managedRoots -contains $root)} | ConvertTo-Json -Compress))
) { throw 'Invalid manifest entry' }
            $hash=$Matches[1]; $rel=$Matches[2]
            if ($seen.ContainsKey($rel)) { throw 'Duplicate manifest entry' }
            $seen[$rel]=$true; $f=Join-Path $root $rel
            if (!(Test-Path -LiteralPath $f -PathType Leaf) -or ((Get-Item -LiteralPath $f -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                (Get-Item -LiteralPath $f).Length -gt 1048576 -or (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant() -cne $hash) { throw 'Modified file' }
        }
        foreach($rel in @('package.json','src/index.ts','src/cli.ts')) { if (!$seen.ContainsKey($rel)) { throw 'Missing entry' } }
        foreach($f in Get-ChildItem -LiteralPath $root -Force) { if (@('.desktop-bridge-bundle','src','package.json') -cnotcontains $f.Name) { throw 'Unexpected file' } }
        foreach($f in Get-ChildItem -LiteralPath $src -Force) { if (!$seen.ContainsKey(('src/'+$f.Name))) { throw 'Unexpected file' } }
        $revision=$lines[0]; $origin='https://github.com/javijec/gentle-session-bridge.git'; $clean=$true
    } catch { $revision=''; $origin=''; $clean=$false }
}
$git=Get-Command git.exe -CommandType Application -ErrorAction SilentlyContinue
if ($git -and (Test-Path -LiteralPath (Join-Path $root '.git'))) {
    $prefix=& $git.Source -C $root rev-parse --show-prefix 2>$null
    if ($LASTEXITCODE -eq 0 -and !$prefix) {
        $revision=(& $git.Source -C $root rev-parse HEAD 2>$null | Out-String).Trim()
        $origin=(& $git.Source -C $root config --get remote.origin.url 2>$null | Out-String).Trim()
        $dirty=& $git.Source -C $root -c core.fsmonitor=false status --porcelain --untracked-files=no 2>$null
        $clean=$LASTEXITCODE -eq 0 -and !$dirty
    }
}
if ($origin -notmatch '^(https://github\.com/|git@github\.com:|ssh://git@github\.com/)[A-Za-z0-9_.-]+/gentle-session-bridge(\.git)?$') { $origin='' }
[Console]::OutputEncoding=New-Object System.Text.UTF8Encoding($false)
[Console]::WriteLine((@{version=[string]$p.version;revision=[string]$revision;origin=[string]$origin;clean=[bool]$clean;managed=[bool]($managedRoots -contains $root)} | ConvertTo-Json -Compress))
