# Copies the planner data of production into the local MongoDB, for testing.
# Without -Full: every user, every beatmap still in progress, and the ranked and graved beatmaps of the last 3 months.
# With -Full: the whole production database, every collection and document.
# Asks for the connection string, so it is never stored or shown.

param([switch]$Full)

$ErrorActionPreference = "Stop"

$tools = "$env:USERPROFILE\tools\mongodb-database-tools-windows-x86_64-100.20.1\bin"
$local = "mongodb://localhost:27017"
$localDb = "bnplanner"

$secure = Read-Host "Production connection string (mongodb+srv://...)" -AsSecureString
$uri = [System.Net.NetworkCredential]::new("", $secure).Password
$db = Read-Host "Production database name (Enter for bnplanner)"
if ([string]::IsNullOrWhiteSpace($db)) { $db = "bnplanner" }

$since = (Get-Date).ToUniversalTime().AddMonths(-3).ToString("yyyy-MM-ddT00:00:00Z")
$work = Join-Path $env:TEMP "planner-copy"
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $work | Out-Null

# Status is stored as a number, 6 is Ranked and 7 is Graved. The old collection names the date dateUpdated, the new one updated.
'{"$or":[{"status":{"$nin":[6,7]}},{"dateUpdated":{"$gte":{"$date":"' + $since + '"}}}]}' | Set-Content -Encoding ascii "$work\old.json"
'{"$or":[{"status":{"$nin":[6,7]}},{"updated":{"$gte":{"$date":"' + $since + '"}}}]}' | Set-Content -Encoding ascii "$work\new.json"

function Invoke-Tool($name) {
    & "$tools\$name.exe" @args --quiet
    if ($LASTEXITCODE -ne 0) { throw "$name failed" }
}

try {
    if ($Full) {
        Write-Host "Copying the whole production database"
        Invoke-Tool mongodump --uri $uri --db $db --out "$work\dump"
    }
    else {
        Write-Host "Copying from production, since $since"
        Invoke-Tool mongodump --uri $uri --db $db --collection users --out "$work\dump"
        Invoke-Tool mongodump --uri $uri --db $db --collection beatmaps --queryFile "$work\old.json" --out "$work\dump"
        Invoke-Tool mongodump --uri $uri --db $db --collection beatmaps2 --queryFile "$work\new.json" --out "$work\dump"
    }

    Write-Host "Replacing the local collections that were copied"
    Invoke-Tool mongorestore --uri $local --nsFrom "$db.*" --nsTo "$localDb.*" --drop "$work\dump"

    Get-ChildItem "$work\dump\$db" -Filter *.bson | ForEach-Object { "{0,-20} {1,10:N0} KB" -f $_.BaseName, ($_.Length / 1KB) }
    Write-Host "Done. Restart the backend so it loads the copied data."
}
finally {
    $uri = $null
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
