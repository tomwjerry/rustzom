param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $MariaDbBin,
    [string] $SqlDirectory = '../code/web/private_php/setup/sql',
    [string] $ScratchDirectory = 'build/su-mysql-smoke'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-FixturePorts {
    $listeners = @(1..5 | ForEach-Object { [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0) })
    try {
        foreach ($listener in $listeners) { $listener.Start() }
        return $listeners | ForEach-Object { $_.LocalEndpoint.Port }
    } finally { foreach ($listener in $listeners) { $listener.Stop() } }
}

function Stop-FixtureProcess($Process) {
    if (!$Process.HasExited) {
        $Process.Kill()
        $Process.WaitForExit()
    }
    $Process.Dispose()
}

function Invoke-FixtureSql([string] $Sql) {
    $result = $Sql | & "$MariaDbBin/mariadb.exe" @sqlArgs
    if ($LASTEXITCODE -ne 0) { throw "Fixture SQL failed. Logs in $run" }
    return $result
}

$Executable = (Resolve-Path -LiteralPath $Executable).Path
$MariaDbBin = (Resolve-Path -LiteralPath $MariaDbBin).Path
$SqlDirectory = (Resolve-Path -LiteralPath $SqlDirectory).Path
$run = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "mysql-$([guid]::NewGuid())")
$data = Join-Path $run.FullName 'db'
$dbPort, $servicePort, $rsmPort, $loginPort, $mailPort = Get-FixturePorts
$password = 'fixture' + [guid]::NewGuid().ToString('N')
$installer = Start-Process -FilePath "$MariaDbBin/mariadb-install-db.exe" -WorkingDirectory $run.FullName `
    -PassThru -WindowStyle Hidden -ArgumentList "--datadir=`"$data`"", "--port=$dbPort", "--password=$password" `
    -RedirectStandardOutput (Join-Path $run.FullName 'install.log') -RedirectStandardError (Join-Path $run.FullName 'install.err')
try {
    if (!$installer.WaitForExit(30000) -or $installer.ExitCode -ne 0) { throw "Fixture database initialization failed. Logs in $run" }
} finally { Stop-FixtureProcess $installer }

$server = Start-Process -FilePath "$MariaDbBin/mariadbd.exe" -WorkingDirectory $run.FullName -WindowStyle Hidden -PassThru `
    -ArgumentList '--no-defaults', "--datadir=`"$data`"", "--port=$dbPort", '--bind-address=127.0.0.1', '--skip-ssl', '--console' `
    -RedirectStandardOutput (Join-Path $run.FullName 'db.log') -RedirectStandardError (Join-Path $run.FullName 'db.err')
try {
    $connectionArgs = '--no-defaults', '--protocol=TCP', '--host=127.0.0.1', "--port=$dbPort", '--skip-ssl',
        '--user=root', "--password=$password"
    $sqlArgs = $connectionArgs + @('--default-character-set=utf8mb4', '--batch', '--skip-column-names')
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        if ($server.HasExited) { throw "Fixture database exited with $($server.ExitCode). Logs in $run" }
        $ready = 'SELECT 1' | & "$MariaDbBin/mariadb.exe" @sqlArgs 2>$null
        if ($LASTEXITCODE -eq 0 -and $ready -eq '1') { break }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    if ($ready -ne '1') { throw "Fixture database failed to listen. Logs in $run" }

    Invoke-FixtureSql 'CREATE DATABASE ring_fixture CHARACTER SET utf8mb4; CREATE DATABASE nel_fixture CHARACTER SET utf8mb4;' | Out-Null
    foreach ($migration in Get-ChildItem -LiteralPath $SqlDirectory -Filter 'ring_domain_*.sql' | Sort-Object Name) {
        Invoke-FixtureSql ("USE ring_fixture;`n" + [IO.File]::ReadAllText($migration.FullName)) | Out-Null
    }
    $seed = @'
INSERT INTO nel_fixture.user (UId,Login,Privilege) VALUES (17,'FixtureAccount',':GM:');
USE ring_fixture;
INSERT INTO ring_users (user_id,user_name) VALUES (17,'FixtureAccount'),(18,'SecondAccount');
INSERT INTO characters (char_id,char_name,user_id,home_mainland_session_id,creation_date,last_played_date)
VALUES (272,'FixtureCsr',17,301,'2026-01-02 00:01:00','2026-01-02 00:02:00'),
       (273,'FixtureName',17,301,'2026-01-02 00:01:00','2026-01-02 00:02:00'),
       (274,'ForbiddenName',17,301,'2026-01-02 00:01:00','2026-01-02 00:02:00'),
       (288,'fixturename',18,302,'2026-01-02 00:01:00','2026-01-02 00:02:00');
INSERT INTO sessions (session_id,state,title,description,plan_date,start_date)
VALUES (401,'ss_open', CONCAT('A',CHAR(39),'B',CHAR(92),CONVERT(0xF09F8C8D USING utf8mb4)),
        'Fixture session','2026-01-02 00:00:00','2026-01-02 03:04:05'),
       (402,'ss_locked','Previously locked','Fixture session','2026-01-02 00:00:00','2026-01-02 03:04:05'),
       (403,'ss_planned','Future session','Fixture session','2026-01-02 00:00:00','2026-01-02 03:04:05'),
       (404,'ss_closed','Past session','Fixture session','2026-01-02 00:00:00','2026-01-02 03:04:05');
'@
    $nelSchema = [IO.File]::ReadAllText((Join-Path $SqlDirectory 'nel_00001.sql'))
    Invoke-FixtureSql ("USE nel_fixture;" + [Environment]::NewLine + $nelSchema) | Out-Null
    Invoke-FixtureSql $seed | Out-Null

    [IO.File]::WriteAllText((Join-Path $run.FullName 'invalid_entity_names.txt'), 'Forbidden*')
    [IO.File]::WriteAllText((Join-Path $run.FullName 'reserved_names.xml'),
        '<?xml version="1.0"?><MAP size="1"><KEY><S>ReservedName</S></KEY><ELM>18</ELM></MAP>')
    [IO.File]::WriteAllText((Join-Path $run.FullName 'guild_names.txt'), 'First Company 301 -2147483648')

    $ring = "ring_db(host=localhost user=root password=$password base=ring_fixture port=$dbPort)"
    $nel = "nel_db(host=localhost user=root password=$password base=nel_fixture port=$dbPort)"
    $config = @"
DontUseNS = 1;
DontUseAES = 1;
UseBS = 0;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
AESAliasName = "su";
HomeMainlandNames = { "301", "Fixture Mainland", "FM" };
StartCommands = {
    "moduleManager.createModule RingSessionManager rsm web(port=$rsmPort) $ring $nel",
    "moduleManager.createModule LoginService ls web(port=$loginPort) $ring $nel",
    "moduleManager.createModule CharacterSynchronisation cs fake_edit_char $ring",
    "moduleManager.createModule EntityLocator el $ring $nel",
    "moduleManager.createModule MailForumNotifierFwd mfnfwd web(port=$mailPort) $ring",
    "moduleManager.createModule ChatUnifierServer cus $ring",
    "el.simCharConn (111:0:0:0) 301",
    "el.listCharacters",
    "renamePlayer (110:0:0:0) FM.fIXTuREnAMe ReservedName",
    "renamePlayer (110:0:0:0) FM.fIXTuREnAMe FixtureRenamed",
    "el.listCharacters",
    "el.simCharConn 273 302",
    "el.simCharDisconn 273 301",
    "el.listCharacters",
    "el.simCharDisconn 273 302",
    "el.listCharacters",
    "cs.dump",
    "cs.dump all",
    "moduleManager.dump"
};
"@
    $cfg = Join-Path $run.FullName 'shard_unifier_service.cfg'
    [IO.File]::WriteAllText($cfg, $config)
    $unifier = Start-Process -FilePath $Executable -WorkingDirectory $run.FullName -WindowStyle Hidden -PassThru `
        -ArgumentList '-A.', '-C.', '-L.', "-P$servicePort", '-Q', '--nobreak'
    try {
        if (!$unifier.WaitForExit(20000) -or $unifier.ExitCode -ne 0) {
            throw "Shard Unifier fixture failed. Logs in $run"
        }
    } finally { Stop-FixtureProcess $unifier }

    $trace = Get-Content -Raw -LiteralPath (Join-Path $run.FullName 'shard_unifier_service.log')
    foreach ($name in 'rsm', 'ls', 'cs', 'el', 'mfnfwd', 'cus') {
        if ($trace -cnotmatch "name = '$name'\s+class =") { throw "Module $name failed to initialize. Logs in $run" }
    }
    if ([regex]::Matches($trace, "Rust MySQL connected to database 'ring_fixture'").Count -ne 6 -or
        [regex]::Matches($trace, "Rust MySQL connected to database 'nel_fixture'").Count -ne 3 -or
        $trace -match 'Mysql error|Mysql_real_connect error|Failed to load account names') {
        throw "Unexpected connection or query results. Logs in $run"
    }
    $session = Invoke-FixtureSql "SELECT CONCAT_WS(',', state,HEX(title),plan_date,start_date) FROM ring_fixture.sessions WHERE session_id=401;"
    if ($session -cne 'ss_locked,4127425CF09F8C8D,2026-01-02 00:00:00,2026-01-02 03:04:05') {
        throw "Session reload and update changed unexpected data. Logs in $run"
    }
    $sessionStates = @(Invoke-FixtureSql "SELECT state FROM ring_fixture.sessions WHERE session_id BETWEEN 401 AND 404 ORDER BY session_id;")
    if (($sessionStates -join ',') -cne 'ss_locked,ss_locked,ss_planned,ss_closed') {
        throw "Unexpected session states after startup recovery. Logs in $run"
    }
    $characterNames = @(Invoke-FixtureSql 'SELECT char_name FROM ring_fixture.characters ORDER BY char_id;')
    if ($characterNames.Count -ne 4 -or $characterNames[0] -cne 'FixtureCsr' -or
        $characterNames[1] -cne 'FixtureRenamed' -or $characterNames[2] -cnotmatch '^Default[a-z]{5}$' -or
        $characterNames[3] -cne 'fixturename') {
        throw "Unexpected character names after load and rename. Logs in $run"
    }
    if ($trace -cnotmatch '1 guild names' -or $trace -cnotmatch '1 reserved names' -or
        $trace -cnotmatch "char_id 273\) : Name 'fixturerenamed' on session 301" -or
        $trace -cnotmatch "char_id 288\) : Name 'fixturename' on session 302") {
        throw "CharacterSynchronisation did not report the expected name registry. Logs in $run"
    }
    $presenceCounts = [regex]::Matches($trace, 'Listing (\d+) connected characters') |
        ForEach-Object { $_.Groups[1].Value }
    if (($presenceCounts -join ',') -cne '1,1,1,0' -or
        $trace -cnotmatch "Character 273 'fixturename\(fixture mainland\)' \[17:1\] connected on shard 301" -or
        $trace -cnotmatch "Character 273 'fixturerenamed\(fixture mainland\)' \[17:1\] connected on shard 301" -or
        $trace -cnotmatch "Character 273 'fixturerenamed\(fixture mainland\)' \[17:1\] connected on shard 302" -or
        $trace -cnotmatch 'character 273 is connected to shard 302, ignoring disconnect from shard 301') {
        throw "Entity Locator did not preserve the character's name and presence through the shard transfer. Logs in $run"
    }
    $lastPlayed = Invoke-FixtureSql "SELECT last_played_date FROM ring_fixture.characters WHERE char_id=273;"
    if (!$lastPlayed -or $lastPlayed -in @('2026-01-02 00:02:00', '0000-00-00 00:00:00')) {
        throw "Entity Locator did not record the last played date. Logs in $run"
    }
    Write-Host 'All six modules initialized over Rust MySQL. The session update preserved UTF-8, escaping and DATETIME fields.'
    Write-Host 'Shard Unifier loaded legacy name files, replaced a forbidden name, and persisted a case-insensitive mainland-scoped rename.'
    Write-Host 'Entity Locator tracked an online rename and shard transfer, ignored the stale disconnect, and cleared presence on logout.'
} finally {
    if (!$server.HasExited) {
        try {
            & "$MariaDbBin/mariadb-admin.exe" @connectionArgs shutdown 2>$null | Out-Null
            [void]$server.WaitForExit(5000)
        } finally { Stop-FixtureProcess $server }
    } else { $server.Dispose() }
}
