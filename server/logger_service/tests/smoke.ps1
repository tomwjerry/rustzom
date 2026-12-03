param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $NativeBin,
    [Parameter(Mandatory)] [string] $SheetId,
    [string] $ReferenceExecutable,
    [string] $ScratchDirectory = "build/logger-smoke"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Skip-NeLString($Reader) {
    $length = $Reader.ReadInt32()
    if ($length -lt 0 -or $Reader.ReadBytes($length).Length -ne $length) {
        throw 'Invalid fixture string'
    }
}

function Normalize-Archive([string] $Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $reader = [IO.BinaryReader]::new([IO.MemoryStream]::new($bytes))
    try {
        if ($reader.ReadInt32() -ne 4) { throw 'Expected four test log definitions' }
        for ($i = 0; $i -lt 4; $i++) {
            Skip-NeLString $reader
            [void]$reader.ReadBoolean()
            Skip-NeLString $reader
            for ($kind = 0; $kind -lt 2; $kind++) {
                $parameters = $reader.ReadInt32()
                for ($p = 0; $p -lt $parameters; $p++) {
                    Skip-NeLString $reader
                    [void]$reader.ReadUInt32()
                    [void]$reader.ReadBoolean()
                }
            }
        }
        if ($reader.ReadInt32() -ne 6) { throw 'Expected six accepted fixture log entries' }
        for ($i = 0; $i -lt 6; $i++) {
            [void]$reader.ReadUInt32()
            $dateOffset = $reader.BaseStream.Position
            $date = $reader.ReadUInt32()
            if ($date -eq 0 -or $date -eq [uint32]::MaxValue) { throw 'Expected ordinary dated fixture logs' }
            [Array]::Clear($bytes, $dateOffset, 4)
            [void]$reader.ReadUInt32()
            if ($reader.ReadUInt32() -ne 101) { throw 'Expected the fixture shard ID' }
            $paramCount = $reader.ReadInt32()
            [void]$reader.ReadBytes($paramCount * 4)
            $lists = $reader.ReadInt32()
            for ($list = 0; $list -lt $lists; $list++) {
                $listCount = $reader.ReadInt32()
                [void]$reader.ReadBytes($listCount * 4)
            }
        }
        $tables = $reader.ReadInt32()
        if ($tables -lt 1) { throw 'Expected parameter tables' }
        for ($table = 0; $table -lt $tables; $table++) {
            $name = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($reader.ReadInt32()))
            $type = $reader.ReadUInt32()
            $values = $reader.ReadInt32()
            for ($value = 0; $value -lt $values; $value++) {
                if ($reader.ReadUInt32() -ne $type) { throw 'Inconsistent value table type' }
                switch ($type) {
                    { $_ -in 0, 2, 3, 6 } { [void]$reader.ReadUInt32() }
                    { $_ -in 1, 5 } { [void]$reader.ReadUInt64() }
                    4 { Skip-NeLString $reader }
                    7 {
                        $offset = $reader.BaseStream.Position
                        [void]$reader.ReadUInt64()
                        # The second fixture item is constructed at runtime. Its
                        # low 32 bits hold its creation timestamp.
                        if ($name -ceq 'ItemId' -and $value -eq 1) {
                            [Array]::Clear($bytes, $offset, 4)
                        }
                    }
                    default { throw "Unknown log value type $type" }
                }
            }
        }
        if ($reader.BaseStream.Position -ne $bytes.Length) { throw 'Unexpected trailing archive bytes' }
        return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
    } finally { $reader.Dispose() }
}

function New-LoggerFixture([string] $Label) {
    $run = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "$Label-$([guid]::NewGuid())")
    $null = New-Item -ItemType Directory -Path (Join-Path $run.FullName 'store/logs')
    Copy-Item -LiteralPath $SheetId -Destination (Join-Path $run.FullName 'sheet_id.bin')
    return $run.FullName
}

function Start-LoggerFixture([string] $Path, [string] $Run, [string] $Commands, [bool] $Quit) {
    $exe = (Resolve-Path -LiteralPath $Path).Path
    $useBackup = [int](-not $Quit)
    $config = @"
DontUseNS = 1;
DontUseAES = 1;
UseBS = $useBackup;
BSHost = "";
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
AESAliasName = "lgs_unifier_01";
SaveFilesDirectory = "store";
StartCommands = { "moduleManager.createModule LoggerService ls"$Commands };
"@
    [IO.File]::WriteAllText((Join-Path $Run 'logger_service.cfg'), $config)
    $arguments = '-A.', '-C.', '-L.', '--nobreak'
    if ($Quit) { $arguments += '-Q' }
    return Start-Process -FilePath $exe -WorkingDirectory $Run -WindowStyle Hidden -PassThru -ArgumentList $arguments
}

function Stop-LoggerFixture($Server) {
    if (-not $Server.HasExited) {
        $Server.Kill()
        $Server.WaitForExit()
    }
    $Server.Dispose()
}

function Invoke-Logger([string] $Path, [string] $Run, [string] $Commands = '') {
    $server = Start-LoggerFixture $Path $Run $Commands $true
    try {
        if (-not $server.WaitForExit(15000)) { throw "Logger fixture timed out. Logs in $Run" }
        if ($server.ExitCode -ne 0) { throw "Logger fixture exited with $($server.ExitCode). Logs in $Run" }
    } finally {
        Stop-LoggerFixture $server
    }
}

function Invoke-QueryFixture([string] $Archive) {
    $run = New-LoggerFixture 'query-read'
    $logs = Join-Path $run 'store/logs'
    $stamp = [DateTime]::Now.AddMinutes(-1).ToString('yyyy-MM-dd_HH-mm-ss', [Globalization.CultureInfo]::InvariantCulture)
    $primary = "hourly_$stamp.binlog"
    $invalid = "hourly_${stamp}_recovered_00001.binlog"
    $alternate = "hourly_${stamp}_recovered_00002.binlog"
    Copy-Item -LiteralPath $Archive -Destination (Join-Path $logs $primary)
    [IO.File]::WriteAllBytes((Join-Path $logs $invalid), [byte[]]@(1,0,0))
    Copy-Item -LiteralPath $Archive -Destination (Join-Path $logs $alternate)
    $server = Start-LoggerFixture $Executable $run ', "ls.queryLogs LogDate > yesterday"' $false
    try {
        $log = Join-Path $run 'logger_service.log'
        $deadline = [DateTime]::UtcNow.AddSeconds(12)
        do {
            $trace = Get-Content -Raw -LiteralPath $log -ErrorAction SilentlyContinue
            if ($trace -match ('Loaded 6 logs from file .*' + [regex]::Escape($primary)) -and
                $trace -match ('Loaded 6 logs from file .*' + [regex]::Escape($alternate)) -and
                $trace -match ('Logger archive .*' + [regex]::Escape($invalid))) { return }
            if ($server.HasExited) { break }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        throw "LQL did not read both archives at the same timestamp and skip the invalid archive. Logs in $run"
    } finally { Stop-LoggerFixture $server }
}

function Invoke-LoggerFixture([string] $Path, [string] $Label, [string] $ReadArchive = '') {
    $run = New-LoggerFixture $Label
    if ($ReadArchive) {
        Copy-Item -LiteralPath $ReadArchive -Destination (Join-Path $run 'fixture.binlog')
        Invoke-Logger $Path $run ', "ls.loadLogs fixture.binlog"'
        $trace = Get-Content -Raw -LiteralPath (Join-Path $run 'logger_service.log')
        if ($trace -cnotmatch 'Loaded 6 logs from file fixture.binlog' -or
            $trace -cnotmatch 'Ho mon bateau' -or $trace -cnotmatch 'cool chat entry') {
            throw "$Label could not read the generated archive. Logs in $run"
        }
        return
    }

    Invoke-Logger $Path $run ', "ls.fillTestLog", "ls.saveLogs"'
    $logs = Join-Path $run 'store/logs'
    $archive = Get-ChildItem -LiteralPath $logs -Filter 'hourly_*.binlog' -File |
        Sort-Object Name | Select-Object -Last 1
    if (-not $archive) { throw "No hourly archive was produced. Logs in $run" }
    return $archive.FullName
}

function Invoke-RecoveryFixture([string] $Archive, [string] $OtherArchive) {
    $run = New-LoggerFixture 'recovery'
    $logs = Join-Path $run 'store/logs'
    $first = '2025-11-18_15-40-00'
    $collision = '2025-11-18_15-41-00'
    $duplicate = '2025-11-18_15-42-00'
    $locked = '2025-11-18_15-43-00'
    $invalid = Join-Path $logs 'minutely_2025-11-18_15-44-00.binlog'
    $temp = Join-Path $logs 'minutely_2025-11-18_15-45-00.binlog.tmp'
    Copy-Item -LiteralPath $Archive -Destination "$logs/minutely_$first.binlog"
    Copy-Item -LiteralPath $OtherArchive -Destination "$logs/minutely_$collision.binlog"
    Copy-Item -LiteralPath $Archive -Destination "$logs/minutely_$duplicate.binlog"
    Copy-Item -LiteralPath $Archive -Destination "$logs/hourly_$duplicate.binlog"
    Copy-Item -LiteralPath $OtherArchive -Destination "$logs/minutely_$locked.binlog"
    [IO.File]::WriteAllText("$logs/hourly_$collision.binlog", 'existing archive')
    [IO.File]::WriteAllBytes($invalid, [byte[]]@(1,0,0))
    [IO.File]::WriteAllText($temp, 'unfinished archive')

    $handle = [IO.File]::Open("$logs/minutely_$locked.binlog", [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        Invoke-Logger $Executable $run ", `"ls.loadLogs store/logs/hourly_$first.binlog`", `"ls.loadLogs store/logs/hourly_${collision}_recovered_00001.binlog`""
        if (!(Test-Path -LiteralPath "$logs/minutely_$locked.binlog") -or
            (Test-Path -LiteralPath "$logs/hourly_$locked.binlog")) {
            throw "A blocked checkpoint move did not retain the source. Logs in $run"
        }
    } finally { $handle.Dispose() }

    $trace = Get-Content -Raw -LiteralPath (Join-Path $run 'logger_service.log')
    if ([regex]::Matches($trace, 'Loaded 6 logs from file store/logs/hourly_').Count -ne 2 -or
        $trace -notmatch 'Logger recovered 3 minute checkpoints' -or $trace -notmatch 'Logger recovery:.*15-44-00') {
        throw "Logger did not recover and read the complete checkpoints. Logs in $run"
    }

    Invoke-Logger $Executable $run
    $hourly = @(Get-ChildItem -LiteralPath $logs -Filter 'hourly_*.binlog' -File)
    $minute = @(Get-ChildItem -LiteralPath $logs -Filter 'minutely_*.binlog' -File)
    if ($hourly.Count -ne 5 -or $minute.Count -ne 1 -or $minute[0].FullName -cne $invalid -or
        [IO.File]::ReadAllText("$logs/hourly_$collision.binlog") -cne 'existing archive' -or
        [IO.File]::ReadAllText($temp) -cne 'unfinished archive' -or [Convert]::ToHexString([IO.File]::ReadAllBytes($invalid)) -cne '010000') {
        throw "Checkpoint recovery changed unexpected files. Logs in $run"
    }
    foreach ($pair in @(
        @($Archive, "$logs/hourly_$first.binlog"),
        @($Archive, "$logs/hourly_$duplicate.binlog"),
        @($OtherArchive, "$logs/hourly_${collision}_recovered_00001.binlog"),
        @($OtherArchive, "$logs/hourly_$locked.binlog")
    )) {
        if ((Get-FileHash -LiteralPath $pair[0]).Hash -cne (Get-FileHash -LiteralPath $pair[1]).Hash) {
            throw "Checkpoint bytes changed during recovery. Logs in $run"
        }
    }
}

$native = (Resolve-Path -LiteralPath $NativeBin).Path
$SheetId = (Resolve-Path -LiteralPath $SheetId).Path
$oldPath = $env:Path
$env:Path = "$native;$env:Path"
try {
    $archive = Invoke-LoggerFixture $Executable 'logger'
    $digest = Normalize-Archive $archive
    Invoke-LoggerFixture $Executable 'rust-read' $archive
    $other = $archive
    if ($ReferenceExecutable) {
        $reference = Invoke-LoggerFixture $ReferenceExecutable 'reference'
        if ($digest -cne (Normalize-Archive $reference)) {
            throw "Archive bytes differ after normalizing fixture timestamps. Rust $archive. C++ $reference"
        }
        Invoke-LoggerFixture $ReferenceExecutable 'cross-read' $archive
        Invoke-LoggerFixture $Executable 'read-cpp' $reference
        $other = $reference
        Write-Output 'Cross-reading succeeded in Rust and C++. The archive bytes matched apart from fixture timestamps.'
    }
    Invoke-RecoveryFixture $archive $other
    Write-Output 'Logger read and recovered checkpoints, preserved blocked or corrupt inputs, and retried without duplicate archives.'
    Invoke-QueryFixture $archive
    Write-Output 'LQL read both archives at the same timestamp and skipped a corrupt archive.'
} finally { $env:Path = $oldPath }
