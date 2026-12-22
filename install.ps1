# Installs pg (Paragma) without Node.js: the program for this computer from
# the latest release, checked against the release's SHA256SUMS, into
# %LOCALAPPDATA%\Programs\paragma, and adds that folder to your PATH.
# Run it again to update.
#
#   irm https://raw.githubusercontent.com/Utku4836/Paragma/main/install.ps1 | iex
#
# $env:PARAGMA_VERSION = '2.0.0' takes that version, $env:PARAGMA_BIN another folder.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # Windows PowerShell downloads many times slower with it
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'https://github.com/Utku4836/Paragma/releases'
    $bin = if ($env:PARAGMA_BIN) { $env:PARAGMA_BIN } else { Join-Path $env:LOCALAPPDATA 'Programs\paragma' }
    # a 32-bit or emulated shell names the computer's own kind in the second one
    $cpu = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    $arch = switch ($cpu) { 'AMD64' { 'x64' } 'ARM64' { 'arm64' } default { throw "paragma: no pg for $cpu" } }
    $name = "pg-windows-$arch.exe"
    $from = if ($env:PARAGMA_VERSION) { "$repo/download/v$($env:PARAGMA_VERSION.TrimStart('v'))" } else { "$repo/latest/download" }

    New-Item -ItemType Directory -Force $bin | Out-Null
    $tmp = Join-Path $bin ('.paragma-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        Write-Host "paragma: downloading $name (about 120 MB)..."
        Invoke-WebRequest -UseBasicParsing "$from/SHA256SUMS" -OutFile "$tmp\sums"
        Invoke-WebRequest -UseBasicParsing "$from/$name.gz" -OutFile "$tmp\pg.gz"
        $in = [IO.File]::OpenRead("$tmp\pg.gz")
        $out = [IO.File]::Create("$tmp\pg.exe")
        try {
            $unzip = New-Object IO.Compression.GZipStream($in, [IO.Compression.CompressionMode]::Decompress)
            $unzip.CopyTo($out)
        } finally { $out.Dispose(); $in.Dispose() }

        $want = Get-Content "$tmp\sums" | ForEach-Object { , ($_ -split '\s+\*?') } | Where-Object { $_[1] -eq $name } | ForEach-Object { $_[0] }
        $got = (Get-FileHash "$tmp\pg.exe" -Algorithm SHA256).Hash
        if (-not $want -or $want -ne $got) { throw 'paragma: the download does not match its checksum; nothing was installed' }
        $version = & "$tmp\pg.exe" --version
        if ($LASTEXITCODE -ne 0) { throw 'paragma: pg does not run on this computer; nothing was installed' }

        # a pg that is running can be renamed, not replaced
        $pg = Join-Path $bin 'pg.exe'
        Get-ChildItem $bin -Filter 'pg.old-*.exe' | Remove-Item -Force -ErrorAction SilentlyContinue
        if (Test-Path $pg) { Rename-Item $pg ('pg.old-' + [Guid]::NewGuid().ToString('N') + '.exe') }
        Move-Item "$tmp\pg.exe" $pg
        Get-ChildItem $bin -Filter 'pg.old-*.exe' | Remove-Item -Force -ErrorAction SilentlyContinue
        Write-Host "paragma: $version is in $pg"
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    $mine = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($mine -split ';') -notcontains $bin) {
        [Environment]::SetEnvironmentVariable('Path', (@($mine, $bin) | Where-Object { $_ }) -join ';', 'User')
        Write-Host "paragma: $bin was added to your PATH; other open terminals see it after a restart"
    }
    if (($env:Path -split ';') -notcontains $bin) { $env:Path = "$env:Path;$bin" }
    $found = (Get-Command pg -ErrorAction SilentlyContinue).Source
    if ($found -and $found -ne $pg) { Write-Host "paragma: another pg comes first on your PATH: $found (from npm: npm uninstall -g paragma)" }
    Write-Host 'Next: pg setup'
}
