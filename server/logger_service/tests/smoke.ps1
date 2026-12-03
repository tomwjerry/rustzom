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

function Invoke-LoggerFixture([string] $Path, [string] $Label, [string] $ReadArchive = '') {
    $exe = (Resolve-Path -LiteralPath $Path).Path
    $run = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "$Label-$([guid]::NewGuid())")
    $null = New-Item -ItemType Directory -Path (Join-Path $run.FullName 'store')
    $commands = '"ls.fillTestLog", "ls.saveLogs"'
    if ($ReadArchive) {
        Copy-Item -LiteralPath $ReadArchive -Destination (Join-Path $run.FullName 'fixture.binlog')
        $commands = '"ls.loadLogs fixture.binlog"'
    }
    $config = @"
DontUseNS = 1;
DontUseAES = 1;
UseBS = 0;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
AESAliasName = "lgs_unifier_01";
SaveFilesDirectory = "store";
StartCommands = { "moduleManager.createModule LoggerService ls", $commands };
"@
    [IO.File]::WriteAllText((Join-Path $run.FullName 'logger_service.cfg'), $config)
    Copy-Item -LiteralPath $SheetId -Destination (Join-Path $run.FullName 'sheet_id.bin')
    $server = Start-Process -FilePath $exe -WorkingDirectory $run.FullName -WindowStyle Hidden -PassThru -ArgumentList '-A.', '-C.', '-L.', '-Q', '--nobreak'
    try {
        if (-not $server.WaitForExit(15000)) { throw "Logger fixture timed out. Logs in $run" }
        if ($server.ExitCode -ne 0) { throw "Logger fixture exited with $($server.ExitCode). Logs in $run" }
        if ($ReadArchive) {
            $trace = Get-Content -Raw -LiteralPath (Join-Path $run.FullName 'logger_service.log')
            if ($trace -cnotmatch 'Loaded 6 logs from file fixture.binlog' -or
                $trace -cnotmatch 'Ho mon bateau' -or $trace -cnotmatch 'cool chat entry') {
                throw "Original logger could not read the generated archive. Logs in $run"
            }
            return
        }
        $logs = Join-Path $run.FullName 'store/logs'
        $archive = Get-ChildItem -LiteralPath $logs -Filter 'hourly_*.binlog' -File |
            Sort-Object Name | Select-Object -Last 1
        if (-not $archive) { throw "No hourly archive was produced. Logs in $run" }
        return $archive.FullName
    } finally {
        if (-not $server.HasExited) { Stop-Process -Id $server.Id }
        $server.Dispose()
    }
}

$native = (Resolve-Path -LiteralPath $NativeBin).Path
$SheetId = (Resolve-Path -LiteralPath $SheetId).Path
$oldPath = $env:Path
$env:Path = "$native;$env:Path"
try {
    $archive = Invoke-LoggerFixture $Executable 'logger'
    $digest = Normalize-Archive $archive
    if ($ReferenceExecutable) {
        $reference = Invoke-LoggerFixture $ReferenceExecutable 'reference'
        if ($digest -cne (Normalize-Archive $reference)) {
            throw "Archive bytes differ after normalizing fixture timestamps. Rust $archive. C++ $reference"
        }
        Invoke-LoggerFixture $ReferenceExecutable 'cross-read' $archive
        Write-Output 'Rust and C++ archives matched apart from fixture timestamps. The C++ logger read the Rust archive.'
    } else {
        Write-Output 'Logger archive smoke checks passed.'
    }
} finally { $env:Path = $oldPath }
