#Requires -Version 7
<#
.SYNOPSIS
  Build this repo's app and make its own Windows installer: <App>-Setup-<version>.exe, for this app alone.

.DESCRIPTION
  The same file is in each app's repo (adzim\installer\); only app.conf is each app's own. Change it here, then copy it
  to the others: -Validate stops when the copies differ.

  The app folder it installs is the one AI Suite installs for this app (SUITE-FORMAT.md in the AI Suite repo, sections
  1 and 2), plus a tools\ folder of its own (Python, Codex, and ffmpeg, which the brain needs for attached pictures), so it needs no AI Suite.
  It goes into %LOCALAPPDATA%\Programs\<App>, not into AI Suite's folder: neither one updates or removes the other.

  Needs: Rust (MSVC toolchain), git, Inno Setup 6 (winget install JRSoftware.InnoSetup), and adzim-agent beside this repo.

.EXAMPLE
  pwsh adzim\installer\build-windows.ps1
  pwsh adzim\installer\build-windows.ps1 -SkipBuild        # from the last build
  pwsh adzim\installer\build-windows.ps1 -SkipBuild -Validate   # check everything, make no installer
#>
param(
  [string] $AgentRepo = (Join-Path $PSScriptRoot '..\..\..\adzim-agent'),
  [string] $Out = (Join-Path $PSScriptRoot '..\..\dist\installer'),
  [string] $Tools,         # a folder with uv.exe, codex.exe, python\, ... (default: the AI Suite build's, else downloaded)
  [string] $App,           # an app folder that is ready (AI Suite's build-windows.ps1 -Installers gives its own): nothing is built
  [string] $CompareWith,   # AI Suite's folder of this app: stop when the files differ (build.json's time and commit aside)
  [switch] $SkipBuild,     # use the last build
  [switch] $Validate,      # only put the app folder together and check it; makes nothing
  [switch] $TestVariant    # another AppId and name ("<App> Test"), to try the installer beside the real app
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Target = 'x86_64-pc-windows-msvc'
$Utf8 = [Text.UTF8Encoding]::new($false)

# ---- this app's settings
$Conf = @{}
foreach ($line in [IO.File]::ReadAllLines((Join-Path $PSScriptRoot 'app.conf'))) {
  if ($line -match '^([A-Z_]+)=(.*)$') { $Conf[$Matches[1]] = $Matches[2].Trim() }
}
foreach ($k in 'NAME', 'APP_ID', 'TEST_APP_ID', 'ABOUT', 'ENGINE', 'CLI', 'CARGO', 'LAUNCHER', 'PORT', 'COPY', 'BRAIN', 'MEMORY') {
  if (-not $Conf[$k]) { throw "app.conf has no $k" }
}
$Name = $Conf.NAME
$Title = if ($TestVariant) { "$Name Test" } else { $Name }
$AppId = if ($TestVariant) { $Conf.TEST_APP_ID } else { $Conf.APP_ID }

function Invoke-Native([string] $What, [scriptblock] $Block) {
  Write-Host "==> $What"
  & $Block
  if ($LASTEXITCODE -ne 0) { throw "$What failed with exit code $LASTEXITCODE" }
}

# ---- the shared files are the same in the apps' repos that are here (line endings aside)
$differs = foreach ($f in 'build-windows.ps1', 'setup.iss', 'build-mac.sh', 'mac-common.sh') {
  $mine = [IO.File]::ReadAllText((Join-Path $PSScriptRoot $f)).Replace("`r`n", "`n")
  foreach ($repo in Get-ChildItem -LiteralPath (Split-Path $Root) -Directory -Filter '*-adzim') {
    $theirs = Join-Path $repo.FullName "adzim\installer\$f"
    if ((Test-Path -LiteralPath $theirs) -and [IO.File]::ReadAllText($theirs).Replace("`r`n", "`n") -cne $mine) { "$f differs from $($repo.Name)'s" }
  }
}
if ($differs) { if ($Validate) { throw ($differs -join '; ') } else { Write-Warning ($differs -join '; ') } }

# ---- where things go
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).Path
$Stage = Join-Path $Out "$Name-stage"
if (Test-Path -LiteralPath $Stage) { Remove-Item -LiteralPath $Stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

if (-not $App) {
  # ---- the brain, before a build that takes long
  if (-not (Test-Path -LiteralPath (Join-Path $AgentRepo 'brain'))) { throw "adzim-agent is not beside this repo ($AgentRepo): clone it there" }
  $AgentRepo = (Resolve-Path -LiteralPath $AgentRepo).Path
  $missing = @('agent_boot.py', 'brain.json', 'agent_alert.py', 'agent_tray.py', 'agent_image.py', 'sounds', $Conf.BRAIN | Where-Object { -not (Test-Path -LiteralPath (Join-Path $AgentRepo "brain\$_")) })
  if ($missing) { throw "adzim-agent\brain is not complete, no installer made: $($missing -join ', ') missing (update adzim-agent)" }

  # ---- build, with the same flags as AI Suite's own build-windows.ps1, word for word: what one compiled the other uses again.
  # A static CRT needs no Visual C++ redistributable on the PC; the others keep this PC's folder names out of the programs.
  # In a file: a folder name may hold a space, and the environment variable splits there
  $bin = Join-Path $Root "target\$Target\release"
  $mark = Join-Path $bin '.ai-suite-built.json'   # the AI Suite build's note of what it built from
  if (-not $SkipBuild) {
    $repos = Split-Path $Root
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $flags = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$repos=src", "--remap-path-prefix=$cargoHome=cargo", '-Clink-arg=/PDBALTPATH:%_PDB%'
    $config = Join-Path $Out 'cargo-release.toml'
    [IO.File]::WriteAllText($config, "[target.$Target]`nrustflags = $(ConvertTo-Json -Compress $flags)`n", $Utf8)
    if (Test-Path -LiteralPath $mark) { Remove-Item -LiteralPath $mark }   # no longer true
    if ($Conf.BUILD_ENV) { $k, $v = $Conf.BUILD_ENV -split '=', 2; $old = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $v) }
    Push-Location $Root
    try {
      $what = $Conf.CARGO -split ' '
      Invoke-Native 'rustup target' { rustup target add $Target }
      Invoke-Native "cargo build ($Name)" { cargo build --release --locked @what --target $Target --config $config }
      Invoke-Native "cargo build ($Name launcher)" { cargo build --release --manifest-path adzim\launcher\Cargo.toml --target $Target --config $config }
    } finally { Pop-Location; if ($Conf.BUILD_ENV) { [Environment]::SetEnvironmentVariable($k, $old) } }
  }

  # ---- the app folder, as AI Suite's package has it
  $App = Join-Path $Stage 'app'; $Adz = Join-Path $App 'adzim'
  New-Item -ItemType Directory -Force -Path $Adz | Out-Null
  foreach ($f in @("$bin\$($Conf.ENGINE).exe", $App), @("$bin\$($Conf.CLI).exe", $Adz),
                 @((Join-Path $Root "adzim\launcher\target\$Target\release\$($Conf.LAUNCHER).exe"), (Join-Path $App "$Name.exe"))) {
    if (-not (Test-Path -LiteralPath $f[0])) { throw "not built yet: $($f[0]) (run without -SkipBuild)" }
    Copy-Item -LiteralPath $f[0] -Destination $f[1]
  }
  # the shared brain: everything but its tests and Python's caches. First: a file of the app's own with the same name wins
  Get-ChildItem -LiteralPath (Join-Path $AgentRepo 'brain') | Where-Object Name -notin 'tests', '__pycache__' | Copy-Item -Destination $Adz -Recurse
  Get-ChildItem -LiteralPath $Adz -Recurse -Directory -Filter '__pycache__' | Remove-Item -Recurse -Force
  foreach ($f in $Conf.COPY -split ' ') {   # paths in the repo, adzim\ first
    $to = Join-Path $App $f; New-Item -ItemType Directory -Force -Path (Split-Path $to) | Out-Null
    Copy-Item -LiteralPath (Join-Path $Root $f) -Destination $to -Force
  }
  foreach ($f in 'NOTICE', 'LICENSE-MIT', 'LICENSE-APACHE') {
    $p = Join-Path $Root $f; if (Test-Path -LiteralPath $p) { Copy-Item -LiteralPath $p -Destination $App }
  }
  if (Test-Path -LiteralPath (Join-Path $Root 'licenses')) { Copy-Item -LiteralPath (Join-Path $Root 'licenses') -Destination $App -Recurse }

  if ($Conf.RELEASE_NOTES) {   # PremiereAI's "What's new"
    Push-Location $Root
    try { $notes = & python -I $Conf.RELEASE_NOTES } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw "$($Conf.RELEASE_NOTES) failed (it needs python on the PATH)" }
    [IO.File]::WriteAllText((Join-Path $Adz 'release-notes.json'), ($notes -join "`n"), $Utf8)
  }

  # its logo: a 256 px PNG and the same in an .ico, from the Mac's .icns (type ic08) when the repo has no PNG of its own
  if ($Conf.LOGO_PNG) {
    Copy-Item -LiteralPath (Join-Path $Root $Conf.LOGO_PNG) -Destination (Join-Path $Adz 'icon.png')
    Copy-Item -LiteralPath (Join-Path $Root $Conf.LOGO_ICO) -Destination (Join-Path $Adz 'icon.ico')
  } else {
    $b = [IO.File]::ReadAllBytes((Join-Path $Root "adzim\brand\$Name.icns")); $i = 8; $png = $null
    while ($i + 8 -le $b.Length -and -not $png) {
      $len = ([int]$b[$i + 4] -shl 24) -bor ([int]$b[$i + 5] -shl 16) -bor ([int]$b[$i + 6] -shl 8) -bor $b[$i + 7]
      if ($len -le 8) { break }
      if ([Text.Encoding]::ASCII.GetString($b, $i, 4) -eq 'ic08') { $png = [byte[]] $b[($i + 8)..($i + $len - 1)] }
      $i += $len
    }
    if (-not $png) { throw "no 256 px image in adzim\brand\$Name.icns" }
    [IO.File]::WriteAllBytes((Join-Path $Adz 'icon.png'), $png)
    $ico = [IO.MemoryStream]::new(); $w = [IO.BinaryWriter]::new($ico)
    foreach ($n in 0, 1, 1) { $w.Write([uint16] $n) }                    # an icon with one image,
    $w.Write([uint32] 0); $w.Write([uint16] 1); $w.Write([uint16] 32)    # 256 x 256 (0 means 256), 32 bits
    $w.Write([uint32] $png.Length); $w.Write([uint32] 22); $w.Write($png); $w.Flush()
    [IO.File]::WriteAllBytes((Join-Path $Adz 'icon.ico'), $ico.ToArray())
  }

  $Version = (Select-String -LiteralPath (Join-Path $Root 'Cargo.toml') -Pattern '^version\s*=\s*"(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
  $commit = if ($SkipBuild -and (Test-Path -LiteralPath $mark)) { (Get-Content -Raw -LiteralPath $mark | ConvertFrom-Json).commit } else { git -C $Root rev-parse HEAD }
  if (-not $commit) { throw 'git could not say which commit this is' }
  $build = [ordered]@{
    version = $Version; commit = $commit; branch = 'adzim'; repo = ''   # never this PC's folder
    built = [datetime]::UtcNow.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", [cultureinfo]::InvariantCulture)
    app_name = $Name; port = [int] $Conf.PORT; engine = "$($Conf.ENGINE).exe"
  }
  [IO.File]::WriteAllText((Join-Path $Adz 'build.json'), ($build | ConvertTo-Json -Compress), $Utf8)
} else {
  $App = (Resolve-Path -LiteralPath $App).Path; $Adz = Join-Path $App 'adzim'
  $ready = Get-Content -Raw -LiteralPath (Join-Path $Adz 'build.json') | ConvertFrom-Json
  if ($ready.app_name -cne $Name -or $ready.repo) { throw "$App is not a finished $Name folder" }
  foreach ($f in "$Name.exe", "$($Conf.ENGINE).exe", 'adzim\agent_boot.py', 'adzim\brain.json', "adzim\$($Conf.BRAIN)", 'adzim\icon.ico', 'adzim\icon.png') {
    if (-not (Test-Path -LiteralPath (Join-Path $App $f))) { throw "no $f in $App" }
  }
  $Version = $ready.version
}

# ---- the tools: AI Suite's build has them (filmcraft-adzim beside this repo), else they are downloaded once
$ToolFiles = 'uv.exe', 'codex.exe', 'codex-code-mode-host.exe', 'codex-command-runner.exe', 'codex-windows-sandbox-setup.exe',
  'rg.exe', 'ffmpeg.exe', 'ffprobe.exe', 'python\python.exe'
function Test-Tools([string] $Dir) { -not ($ToolFiles | Where-Object { -not (Test-Path -LiteralPath (Join-Path $Dir $_)) }) }
function Save-Asset([string] $Repo, [string] $Pattern, [string] $Into) {
  $headers = @{ 'User-Agent' = 'installer-build' }
  if ($env:GITHUB_TOKEN) { $headers.Authorization = "Bearer $env:GITHUB_TOKEN" }
  $rel = Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest" -Headers $headers
  $asset = $rel.assets | Where-Object name -Match $Pattern | Select-Object -First 1
  if (-not $asset) { throw "no download matching '$Pattern' in $Repo $($rel.tag_name)" }
  $file = Join-Path $Into $asset.name
  Write-Host "==> download $($asset.name) ($Repo $($rel.tag_name))"
  Invoke-WebRequest $asset.browser_download_url -OutFile $file
  if ($asset.digest -like 'sha256:*' -and "sha256:$((Get-FileHash -LiteralPath $file).Hash)" -ne $asset.digest) { throw "$($asset.name) arrived damaged" }
  $dir = Join-Path $Into ($Repo -replace '/', '-')
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
  Invoke-Native "unpack $($asset.name)" { & (Join-Path $env:WINDIR 'System32\tar.exe') -xf $file -C $dir } | Out-Null   # .zip too
  return $dir
}
function Save-Tools([string] $To) {
  $tmp = Join-Path ([IO.Path]::GetTempPath()) "installer-tools-$PID"
  New-Item -ItemType Directory -Force -Path $tmp, $To | Out-Null
  try {
    # Codex runs each tool call through codex-code-mode-host.exe beside it, so all its programs go in, not codex.exe alone
    foreach ($dir in (Save-Asset 'astral-sh/uv' '^uv-x86_64-pc-windows-msvc\.zip$' $tmp),
                     (Save-Asset 'openai/codex' '^codex-package-x86_64-pc-windows-msvc\.tar\.gz$' $tmp),
                     (Save-Asset 'BtbN/FFmpeg-Builds' '^ffmpeg-master-latest-win64-lgpl\.zip$' $tmp)) {
      Get-ChildItem -LiteralPath $dir -Recurse -File | Where-Object Name -in $ToolFiles | Copy-Item -Destination $To -Force
    }
    # Python without the parts no brain uses; its licence stays beside it
    Invoke-Native 'Python 3.12' { & (Join-Path $To 'uv.exe') python install 3.12 --install-dir "$tmp\python" --no-bin --no-registry }
    $py = Join-Path $To 'python'
    if (Test-Path -LiteralPath $py) { Remove-Item -LiteralPath $py -Recurse -Force }
    Copy-Item -LiteralPath (Get-ChildItem -LiteralPath "$tmp\python" -Directory -Filter 'cpython-3.12.*-windows-x86_64-none' | Where-Object LinkType -EQ $null | Select-Object -Last 1).FullName -Destination $py -Recurse
    foreach ($d in 'tcl', 'include', 'libs', 'Scripts', 'Lib\test', 'Lib\idlelib', 'Lib\tkinter', 'Lib\turtledemo', 'Lib\ensurepip', 'Lib\site-packages') {
      if (Test-Path -LiteralPath "$py\$d") { Remove-Item -LiteralPath "$py\$d" -Recurse -Force }
    }
    Get-ChildItem -LiteralPath $py -Recurse -File | Where-Object { $_.Extension -eq '.pdb' -or $_.Name -match '^(tcl|tk|_tkinter|_test)' } | Remove-Item -Force
    Get-ChildItem -LiteralPath $py -Recurse -Directory -Filter '__pycache__' | Remove-Item -Recurse -Force
  } finally { Remove-Item -LiteralPath $tmp -Recurse -Force }
}
if ($Tools) {
  if (-not (Test-Tools $Tools)) { throw "$Tools does not have all of: $($ToolFiles -join ', ')" }
} else {
  $Tools = Join-Path (Split-Path $Root) 'filmcraft-adzim\dist\aiclient\cache\tools'
  if (-not (Test-Tools $Tools)) {
    $Tools = Join-Path $Out 'tools-cache'
    if ($Validate) { Write-Host '    (the tools are not here yet: a real run downloads them, about 500 MB)' }
    elseif (-not (Test-Tools $Tools)) { Save-Tools $Tools }
  }
}
$Tools = [IO.Path]::GetFullPath($Tools)

# ---- checks: nothing private goes out
$bad = Get-ChildItem -LiteralPath $App -Recurse -Force | Where-Object {
  $_.Name -in 'auth.json', '.credentials.json', 'credentials.json', '.claude.json', '.codex', '.claude', '.git', 'tests' -or $_.Extension -in '.rs', '.key', '.pem' -or $_.LinkType
}
if ($bad) { throw "This must not go into an installer: $($bad.FullName -join ', ')" }
$home1 = [regex]::Escape($env:USERPROFILE); $home2 = $home1.Replace('\\', '\\\\')
$texts = Get-ChildItem -LiteralPath $App -Recurse -File | Where-Object Extension -in '.py', '.json', '.md', '.js', '.mjs', '.html', '.txt', ''
$told = $texts | Select-String -Pattern "$home1|$home2|github\.com/Adzimmm/(vectorai|wordai|effectai|audioai)" -List
if ($told) { throw "A folder of this PC or a private repo's address is in: $($told.Path -join ', ')" }
$engine = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes((Join-Path $App "$($Conf.ENGINE).exe")))
if ($engine.Contains((Split-Path $Root), 'OrdinalIgnoreCase')) {
  Write-Warning "$($Conf.ENGINE).exe holds this PC's folder names (Rust's error texts): it was built before the flags that leave them out. Build again without -SkipBuild to leave them out."
}
$engine = $null
$files = @(Get-ChildItem -LiteralPath $App -Recurse -File)
Write-Host ('==> {0} {1}: {2} files, {3:N0} MB, brain {4}' -f $Name, $Version, $files.Count, (($files | Measure-Object Length -Sum).Sum / 1MB),
  (Get-Content -Raw -LiteralPath (Join-Path $Adz 'brain.json') | ConvertFrom-Json).version)

if ($CompareWith) {
  function Get-List([string] $Dir) {
    $t = @{}
    foreach ($f in Get-ChildItem -LiteralPath $Dir -Recurse -File -Force) {
      $rel = [IO.Path]::GetRelativePath($Dir, $f.FullName)
      if ($rel -eq 'adzim\build.json') { $j = Get-Content -Raw -LiteralPath $f.FullName | ConvertFrom-Json; $t[$rel] = "$($j.version) $($j.app_name) $($j.port) $($j.engine)" }
      else { $t[$rel] = (Get-FileHash -LiteralPath $f.FullName).Hash }
    }
    return $t
  }
  $mine = Get-List $App; $theirs = Get-List (Resolve-Path -LiteralPath $CompareWith).Path
  $diff = foreach ($k in @($mine.Keys) + @($theirs.Keys) | Sort-Object -Unique) {
    if (-not $theirs.ContainsKey($k)) { "only here: $k" } elseif (-not $mine.ContainsKey($k)) { "only in AI Suite's: $k" } elseif ($mine[$k] -ne $theirs[$k]) { "different: $k" }
  }
  if ($diff) { throw "Not the same as ${CompareWith}:`n  $($diff -join "`n  ")" }
  Write-Host '    the same files as AI Suite has for this app'
}
if ($Validate) {
  Remove-Item -LiteralPath $Stage -Recurse -Force
  Write-Output "OK: $Name can be made into an installer (nothing was made: -Validate)"; return
}

# ---- the installer
$own = @('The programs in this folder belong to their own projects:', '',
  'uv (uv.exe): MIT or Apache-2.0, https://github.com/astral-sh/uv',
  'Codex (codex*.exe): Apache-2.0, https://github.com/openai/codex',
  'ripgrep (rg.exe): MIT or the Unlicense, https://github.com/BurntSushi/ripgrep',
  'Python (python): PSF License, python\LICENSE.txt',
  'FFmpeg (ffmpeg.exe, ffprobe.exe): LGPL-2.1 or later, https://ffmpeg.org (this build and its source: https://github.com/BtbN/FFmpeg-Builds)')
$licences = Join-Path $Stage 'LICENCES.txt'
[IO.File]::WriteAllText($licences, ($own -join "`r`n") + "`r`n", $Utf8)

$mb = [math]::Ceiling((Get-ChildItem -LiteralPath $App, $Tools -Recurse -File | Measure-Object Length -Sum).Sum / 1MB / 50) * 50
$req = Join-Path $Stage 'system-requirements.txt'
[IO.File]::WriteAllText($req, @"
Please check that this PC can run $Name before you install it.

$Name $Version
$($Conf.ABOUT)

System: Windows 10 or Windows 11, 64-bit (x64)
Processor: 64-bit, 4 cores or more
Memory: 8 GB; $($Conf.MEMORY)
Graphics: a graphics card or chip that supports DirectX 12 or Vulkan
Disk space: $mb MB for $Name and its tools, and room for your projects
Screen: 1366 x 768 or larger

No administrator rights: the setup installs for your Windows account only.

The Agent needs the internet, and your own Claude or ChatGPT account with a plan that includes Claude Code or Codex. You sign in from the Agent panel; no API key is needed. Codex (for ChatGPT) comes with $Name. Claude Code does not: if this PC has none, your first Claude sign-in in the Agent panel installs it (about 300 MB).

If you use AI Suite: AI Suite installs and updates $Name too, so you do not need this setup.
"@.Replace("`r`n", "`n").Replace("`n", "`r`n"), [Text.UTF8Encoding]::new($true))

# the wizard's pictures: the app's logo on near-black (the welcome page) and on white, at 100% and 250%
Add-Type -AssemblyName System.Drawing
$logo = [Drawing.Image]::FromFile((Join-Path $Adz 'icon.png'))
$pictures = foreach ($p in @(164, 314), @(410, 785), @(55, 55), @(138, 138)) {
  $w, $h = $p; $bmp = [Drawing.Bitmap]::new($w, $h, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.InterpolationMode = 'HighQualityBicubic'; $g.TextRenderingHint = 'AntiAliasGridFit'
  if ($h -gt $w) {
    $g.Clear([Drawing.Color]::FromArgb(0x14, 0x13, 0x1c))
    $s = [int]($w * 0.52); $g.DrawImage($logo, [int](($w - $s) / 2), [int]($h * 0.3), $s, $s)
    $font = [Drawing.Font]::new('Segoe UI Semibold', [float]($w * 0.105), [Drawing.GraphicsUnit]::Pixel)
    $fmt = [Drawing.StringFormat]::new(); $fmt.Alignment = 'Center'
    $g.DrawString($Name, $font, [Drawing.Brushes]::White, [Drawing.RectangleF]::new(0, [float]($h * 0.3 + $s + $w * 0.06), $w, $w * 0.2), $fmt)
  } else { $g.Clear([Drawing.Color]::White); $g.DrawImage($logo, 0, 0, $w, $h) }
  $g.Dispose(); $file = Join-Path $Stage "wizard-$w.bmp"; $bmp.Save($file, [Drawing.Imaging.ImageFormat]::Bmp); $bmp.Dispose(); $file
}
$logo.Dispose()

$iscc = @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") |
  Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 is not installed: winget install JRSoftware.InnoSetup' }
$file = "$($Title -replace ' ', '-')-Setup-$Version"
$defines = @{
  Title = $Title; ExeName = "$Name.exe"; Engine = "$($Conf.ENGINE).exe"; Folder = $Name; Id = $AppId; Version = $Version
  NumVersion = ($Version -replace '-.*$'); Year = (Get-Date).Year; Source = $App; Tools = $Tools; ToolLicences = $licences; OutDir = $Out; OutName = $file
  Requirements = $req; BigPictures = "$($pictures[0]),$($pictures[1])"; SmallPictures = "$($pictures[2]),$($pictures[3])"
}.GetEnumerator() | ForEach-Object { "/D$($_.Key)=$($_.Value)" }
Invoke-Native 'installer (Inno Setup)' { & $iscc /Q @defines (Join-Path $PSScriptRoot 'setup.iss') }
Remove-Item -LiteralPath $Stage -Recurse -Force
$exe = Get-Item -LiteralPath (Join-Path $Out "$file.exe")
Write-Output ('Done: {0} ({1:N0} MB)' -f $exe.FullName, ($exe.Length / 1MB))
