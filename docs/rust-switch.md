# The beta to Rust, and production on Rust

Phase 9 of [the rewrite](rust-rewrite.md). The Rust backend in [`backend/`](../backend) is the planner's only backend: the Kotlin
one is removed (its last commit is the local tag `kotlin-backend-final`). Two things are left to do in AWS, once each:

1. **Move the beta** (`bnplanner-beta`, `beta-bnplanner.greaper.net`), which still runs the Kotlin backend on Tomcat, to the Rust
   backend. There is no going back to Kotlin afterwards; going back means the previous Rust version.
2. **Set up production** (`bnplanner.greaper.net`) with the same template, on Rust from the start.

Nothing here runs on its own: every step is a command you run or a button you press.

## How it works

| | The beta today (Kotlin) | Rust, the beta after the move and production |
|---|---|---|
| Beanstalk platform | Tomcat 11 Corretto 21 on Amazon Linux 2023 | Go 1 on Amazon Linux 2023, only for nginx and the `Procfile`. The planner is a prebuilt binary. |
| Bundle | `ROOT.war` and `.platform/` | `bnplanner.zip` from [`backend/bundle.sh`](../backend/bundle.sh): `Procfile`, `bin/bnplanner`, `.platform/` |
| nginx → backend | `127.0.0.1:8080` | `127.0.0.1:5000`, the `PORT` the template sets |
| Settings | `mongodb.host`, `osu.clientId`, … as Java properties | the same keys as environment variables: `MONGODB_HOST`, `OSU_CLIENTID`, … |
| Memory settings | `Xms 512m`, `Xmx 1280m` | none |
| Passwords | Secrets Manager → `/etc/bnplanner/secrets.yml` (readable by Tomcat) | the same secret and file, readable by `webapp` |
| Certificate, CloudFront, security group | | unchanged |
| Discord slash commands | gateway (a connection JDA keeps open) | Discord POSTs them to `/v2/discord/interactions` |
| Bot online in Discord | JDA's gateway connection | a gateway connection only for that (`discord.presence`, on by default); the bot's intents in the developer portal stay all off |
| Beanstalk environment | `bnplanner-beta` | `bnplanner-beta-rs`; production `bnplanner-production` |
| Deployed by | Release (a `v*` tag) | Release (a `v*` tag, or Run workflow): [`release.yml`](../.github/workflows/release.yml) → [`deploy.yml`](../.github/workflows/deploy.yml) |

[`infra/planner.yml`](../infra/planner.yml) only runs the Rust backend. CloudFormation can't move an environment to another
platform in place: a new `SolutionStackName` replaces the environment, and a replacement needs a new name. So the beta's move
gives the template a new `EnvironmentName`, `bnplanner-beta-rs`, and one `aws cloudformation deploy`:

1. creates the new environment next to the old one, running `VersionLabel`, with its own instance and fixed IP address,
2. points the origin address (`OriginRecord`) at the new IP address,
3. removes the old environment.

If the new environment fails to start, CloudFormation rolls back and the old one keeps running untouched. It takes 10 to 20
minutes. Both backends read and write the same MongoDB documents, so nothing is migrated. Sessions can't move between them:
everyone logs in once more.

Production gets no `EnvironmentName` and is called `bnplanner-production`.

## Deploying, and going back

The Release workflow is the one way to deploy, for every environment:

- **A `v*` tag** builds and tests `backend/` and the website once; each environment then waits for its approval and gets the
  backend first, then the website.
- **Run workflow** (GitHub → Actions → Release, on a tag or a branch) does the same for the environment you pick, with an
  action:
  - `deploy`: as for a tag.
  - `upload`: only adds the backend as an application version and names it in the run's summary (like `v2.1.0-14-1`), for the
    `VersionLabel` of an environment that `infra/planner.yml` is about to create or replace. Nothing runs it, the website
    isn't touched.

A deploy waits until Beanstalk runs the new version, and goes back to the version that ran before when it doesn't come up
healthy (the website isn't deployed then). An environment that doesn't exist stops the deploy before anything changes.

**Going back** by hand, to the previous Rust version (a minute of downtime; the labels are in Beanstalk → Applications →
bnplanner → Application versions):

```powershell
aws elasticbeanstalk update-environment --region eu-west-1 --profile admin --environment-name bnplanner-beta-rs --version-label <earlier label>
```

The website of that earlier version: Release → Run workflow on its tag, `deploy`. That builds the same code again and deploys
backend and website together.

## Moving the beta

### Once, well before

- [ ] **The Go platform's current name.** If it is newer than `GoSolutionStackName` in the template, pass it along when
      moving (`GoSolutionStackName=...`):

  ```powershell
  aws elasticbeanstalk list-available-solution-stacks --region eu-west-1 --query "SolutionStacks[?contains(@, 'Amazon Linux 2023') && contains(@, 'running Go')]"
  ```

- [ ] **The application's version lifecycle** must keep enough versions to go back to (Beanstalk console → Applications →
      bnplanner → Application versions → Settings): off, or keeping at least the last 10 versions.

- [ ] **Upload a Rust version:** GitHub → Actions → *Release* → Run workflow, on `master` once this is merged (or a tag on it),
      environment `beta`, action `upload`, and approve it. The run's summary names it: the **label**.

- [ ] **Rehearse on a throwaway environment**, about a week before. It proves the platform, the hooks, the passwords file, the
      setting names and the start, without touching the running beta. Use a copy of the database with everything that writes
      or posts turned off:

  ```powershell
  aws elasticbeanstalk create-environment --region eu-west-1 --profile admin --application-name bnplanner --environment-name bnplanner-rehearsal --solution-stack-name "64bit Amazon Linux 2023 v4.11.4 running Go 1" --version-label <label> --option-settings Namespace=aws:elasticbeanstalk:environment,OptionName=EnvironmentType,Value=SingleInstance Namespace=aws:ec2:instances,OptionName=InstanceTypes,Value=t4g.small Namespace=aws:ec2:instances,OptionName=SupportedArchitectures,Value=arm64 Namespace=aws:autoscaling:launchconfiguration,OptionName=IamInstanceProfile,Value=bnplanner-beta-backend Namespace=aws:autoscaling:launchconfiguration,OptionName=DisableIMDSv1,Value=true Namespace=aws:elasticbeanstalk:application:environment,OptionName=CERTIFICATE_DOMAIN,Value=beta-bnplanner-origin.greaper.net Namespace=aws:elasticbeanstalk:application:environment,OptionName=SECRET_ID,Value=bnplanner-beta/backend Namespace=aws:elasticbeanstalk:application:environment,OptionName=PORT,Value=5000 Namespace=aws:elasticbeanstalk:application:environment,OptionName=MONGODB_HOST,Value=<host> Namespace=aws:elasticbeanstalk:application:environment,OptionName=MONGODB_USERNAME,Value=<user> Namespace=aws:elasticbeanstalk:application:environment,OptionName=MONGODB_DB,Value=<copy of the database>
  ```

  It gets the default security group (port 80 open) and no address in DNS, so check it from the instance itself: Session
  Manager (EC2 console → the instance → Connect), then `curl -s localhost:5000/actuator/health`, `curl -s localhost/v2/session`
  (through nginx), `sudo ls -l /etc/bnplanner/` (owned by `root:webapp`, mode 640), `sudo tail -50 /var/log/eb-hooks.log` and
  `sudo tail -50 /var/log/web.stdout.log`. Its certificate request counts towards Let's Encrypt's limit (see Risks). Delete it
  afterwards:

  ```powershell
  aws elasticbeanstalk terminate-environment --region eu-west-1 --profile admin --environment-name bnplanner-rehearsal
  ```

### The day before

- [ ] **The Discord public key:** Discord developer portal → Applications → the beta's bot → General Information → Public Key.
      Not a secret, it goes into the `DiscordPublicKey` parameter.

- [ ] **Optional, a shorter DNS time for the origin address.** CloudFront may keep reaching the old instance's address for up
      to `OriginTtl` (300) seconds after the move, while CloudFormation removes it. To make that a minute, lower it with the
      template the beta runs now, from the tag (the current template would already move it):

  ```powershell
  git show kotlin-backend-final:infra/planner.yml > $env:TEMP\planner-kotlin.yml
  ```

  ```powershell
  aws cloudformation create-change-set --region eu-west-1 --profile admin --stack-name bnplanner-beta --change-set-name ttl --template-body file://$env:TEMP\planner-kotlin.yml --capabilities CAPABILITY_NAMED_IAM --parameters ParameterKey=OriginTtl,ParameterValue=60 ParameterKey=CloudFrontCertificateArn,UsePreviousValue=true ParameterKey=MongoHost,UsePreviousValue=true ParameterKey=MongoUsername,UsePreviousValue=true ParameterKey=MongoPassword,UsePreviousValue=true ParameterKey=OsuClientId,UsePreviousValue=true ParameterKey=OsuClientSecret,UsePreviousValue=true ParameterKey=DiscordToken,UsePreviousValue=true
  ```

  ```powershell
  aws cloudformation describe-change-set --region eu-west-1 --profile admin --stack-name bnplanner-beta --change-set-name ttl --query "Changes[].ResourceChange.[Action,LogicalResourceId,Replacement]" --output table
  ```

  Execute it (`aws cloudformation execute-change-set` with the same names) only when it changes `OriginRecord` and nothing is
  replaced, otherwise delete it and skip this step. Add any other parameter the stack was created with, with
  `UsePreviousValue=true`.

### The move

At a quiet moment. Tell the users they'll have to log in again.

1. **Stop the Kotlin bot and background jobs**, so they never run next to the Rust ones (each change would be posted to
   Discord twice, and both would sync from osu!). This restarts Tomcat, about a minute; the planner itself keeps working.
   The environment is removed in step 3 anyway, so this change isn't kept anywhere.

   ```powershell
   aws elasticbeanstalk update-environment --region eu-west-1 --profile admin --environment-name bnplanner-beta --option-settings Namespace=aws:elasticbeanstalk:application:environment,OptionName=discord.enabled,Value=false Namespace=aws:elasticbeanstalk:application:environment,OptionName=osu.follow-events.enabled,Value=false Namespace=aws:elasticbeanstalk:application:environment,OptionName=osu.follow-groups.enabled,Value=false Namespace=aws:elasticbeanstalk:application:environment,OptionName=osu.background-sync.enabled,Value=false
   ```

   ```powershell
   aws elasticbeanstalk wait environment-updated --region eu-west-1 --environment-names bnplanner-beta
   ```

   From here until step 4, slash commands in Discord get no answer.

2. **GitHub:** Settings → Environments → beta → Variables: `BEANSTALK_ENVIRONMENT` = `bnplanner-beta-rs`. A release in the
   minutes until step 3 is done then stops at "Check the environment", instead of putting the Rust bundle on Tomcat.

3. **Move.** The passwords and every other parameter keep their values:

   ```powershell
   aws cloudformation deploy --region eu-west-1 --profile admin --stack-name bnplanner-beta --template-file infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --parameter-overrides EnvironmentName=bnplanner-beta-rs VersionLabel=<label> DiscordPublicKey=<public key>
   ```

   What the template sets on the new environment, so nothing has to be set by hand in Beanstalk:
   - the Go platform instead of Tomcat, and no `Xms`/`Xmx` (the Go platform would refuse the Tomcat settings),
   - `PORT=5000`, where nginx sends the requests,
   - every setting under its environment variable name (`MONGODB_HOST`, `OSU_CLIENTID`, `LOGIN_WEBSITEURL`,
     `DISCORD_ENABLED`, …), with the same values,
   - `DISCORD_PUBLICKEY`,
   - `SECRET_ID` and `CERTIFICATE_DOMAIN` as before: the same secret (`mongodb.password`, `osu.clientSecret`,
     `discord.token`) in the same file.

   If it fails, CloudFormation goes back on its own and `bnplanner-beta` runs Kotlin as before. Turn its bot and jobs back on
   (step 1 with `true`), set `BEANSTALK_ENVIRONMENT` back to `bnplanner-beta`, and look at the stack's events and
   `/var/log/eb-hooks.log` of the failed instance (it's in the environment's logs in CloudWatch until it's removed). Until the
   move works, don't push a tag: the beta can only run Rust versions from now on.

4. **Discord:** developer portal → the beta's bot → General Information → **Interactions Endpoint URL** =
   `https://beta-bnplanner.greaper.net/v2/discord/interactions` → Save. Discord sends a PING and a call with a wrong signature
   straight away, so this only saves once the Rust backend answers on the address (step 3 done, and up to `OriginTtl` for the
   origin address). From then on Discord sends slash commands there instead of over the gateway. Then register the commands
   once for the whole application, with the bot token from the secret, from `backend/`:

   ```powershell
   $env:DISCORD_TOKEN = "<bot token>"; cargo run --bin register-discord-commands
   ```

   This also removes the copies JDA registered in each server, so `/planner` shows once, and uploads the four gamemode emojis
   the messages show (`mode_osu`, `mode_taiko`, `mode_catch`, `mode_mania`, built into the command) when the bot doesn't have
   them yet. The backend looks the emojis up when it starts, so restart it once after their first upload; until then the
   messages name the gamemodes in text, like `osu!taiko`:

   ```powershell
   aws elasticbeanstalk restart-app-server --region eu-west-1 --profile admin --environment-name bnplanner-beta-rs
   ```

   Try `/planner register` and `/planner remove` in a test channel (`backend/src/discord/README.md` has the details).

5. **Check it:**

   ```powershell
   curl.exe -s https://beta-bnplanner.greaper.net/v2/session
   ```

   ```powershell
   aws elasticbeanstalk describe-environment-health --region eu-west-1 --environment-name bnplanner-beta-rs --attribute-names All
   ```

   Then log in on the website, open the planner, change something and see it arrive in another browser (the long-poll), and
   see that a beatmap change is posted to Discord once.

6. **Afterwards:** leave the version to the releases again, and the DNS time as it was if you lowered it. In a change set
   first, which should only show `Backend` (and `OriginRecord`) as `Modify` with `Replacement: False`:

   ```powershell
   aws cloudformation deploy --region eu-west-1 --profile admin --stack-name bnplanner-beta --template-file infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --no-execute-changeset --parameter-overrides VersionLabel="" OriginTtl=300
   ```

   Execute the change set it names (`aws cloudformation execute-change-set`) when it shows only that. Until then, any later
   update of the stack would put the moved version back on the environment. Then a release (a tag, or
   Run workflow with `deploy`) deploys the website along with the backend, as before.

## Production on Rust

The same template as the beta, following [Setting up beta in `infra/README.md`](../infra/README.md#setting-up-beta) with
production's names, and its section [Moving bnplanner.greaper.net over](../infra/README.md#moving-bnplannergreapernet-over).
What differs:

- [ ] **Discord.** A Discord application has one Interactions Endpoint URL. Production needs its own bot application (its token
      in `DiscordToken`, its public key in `DiscordPublicKey`), or takes over the beta's, which then gets no slash commands.
      Messages to channels work for both either way.
- [ ] **osu!:** its own OAuth application with the callback `https://bnplanner.greaper.net/login/oauth2/code/osu`.
- [ ] **A version to start with.** Application versions belong to the application `bnplanner`, not to an environment, so the
      label the beta runs works (or upload one with Release → Run workflow, `beta`, `upload`). Without one the environment
      starts with Beanstalk's sample application, which doesn't get the certificate hook.
- [ ] **Create the stack** (passwords read as in `infra/README.md`; `CreateGitHubOidcProvider=false`, as the beta's stack
      already made the GitHub provider):

  ```powershell
  aws cloudformation deploy --region eu-west-1 --profile admin --stack-name bnplanner-production --template-file infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --parameter-overrides Name=production Domain=bnplanner.greaper.net OriginDomain=bnplanner-origin.greaper.net CloudFrontCertificateArn=... MongoHost=... MongoDatabase=... MongoUsername=... "MongoPassword=$mongoPassword" OsuClientId=... "OsuClientSecret=$osuSecret" "DiscordToken=$discordToken" DiscordPublicKey=... GitHubEnvironment=production CreateGitHubOidcProvider=false VersionLabel=<label>
  ```

  The instance asks Let's Encrypt for its certificate as it starts, which only works once Namecheap hands
  `bnplanner-origin.greaper.net` to the new Route 53 zone. The zone is made first, so add the NS records (the stack's
  `OriginNameServers`) as soon as it shows in the stack's events; if the first start was too early, deploy the version again
  once `nslookup -type=NS bnplanner-origin.greaper.net` shows the AWS name servers.
- [ ] **GitHub:** an environment `production` with the stack's outputs as variables and you as reviewer (as for `beta`). Then
      add it to [`release.yml`](../.github/workflows/release.yml): `production` in the `environment` options, and a job

  ```yaml
  production:
    needs: [backend, frontend, beta]
    # A tag reaches production only after the beta; Run workflow on production skips the beta
    if: ${{ !cancelled() && !failure() && (github.event_name == 'push' || inputs.environment == 'production') }}
    uses: ./.github/workflows/deploy.yml
    with:
      environment: production
      action: ${{ inputs.action || 'deploy' }}
    permissions:
      contents: read
      id-token: write
  ```

  Add the job only once the GitHub environment has its reviewers: a job naming an environment that doesn't exist yet creates
  it without protection.
- [ ] **The website:** Release → Run workflow, `production`, `deploy`.
- [ ] **Discord:** the Interactions Endpoint URL `https://bnplanner.greaper.net/v2/discord/interactions` and
      `cargo run --bin register-discord-commands` with production's bot token, as in step 4 of the move. It uploads the
      gamemode emojis to production's bot too; restart the backend once afterwards so it finds them.
- [ ] Once it runs: the old Kotlin environment `bnplanner-env` and the rest of [Cleaning up afterwards](../infra/README.md#cleaning-up-afterwards).

## Watching it

For the beta; production the same with `bnplanner-production`.

- **Health:** Beanstalk console → `bnplanner-beta-rs` → Health (enhanced: requests, 5xx, latency p99 from the nginx log), or
  `describe-environment-health` above. A crashing binary shows as *Severe*, with the process restarting.
- **Logs** in CloudWatch, under `/aws/elasticbeanstalk/bnplanner-beta-rs/`:
  - `var/log/web.stdout.log`: the planner itself (its `tracing` lines, `Listening on 0.0.0.0:5000` at the start),
  - `var/log/eb-hooks.log`: the certificate and passwords hooks,
  - `var/log/nginx/error.log`: nginx, like 502s when the planner isn't listening.
- **On the instance:** Session Manager, then `systemctl status web`, `sudo journalctl -u web -n 100`,
  `curl -s localhost:5000/actuator/health`.
- **MongoDB Atlas:** the cluster's metrics (operations, connections) and the Real Time panel.
- **Discord:** slash commands answer, messages arrive once.

## Measuring afterwards

On the beta, compared with the same days of the week before the move, written into the Progress of [the rewrite](rust-rewrite.md).

- [ ] **Memory** of the planner with the whole ranked history loaded. The goal is under 100 MB (Kotlin: about 500 MB). On the
      instance: `ps -o rss=,etime=,cmd= -C bnplanner` (RSS in KB), right after the start, after the first full sync and after a
      day, and `free -m` for the instance as a whole. Beanstalk doesn't report memory on its own.
- [ ] **CPU:** CloudWatch → EC2 → the instance → `CPUUtilization`, and `CPUCreditBalance` (a t4g earns credits below its
      baseline). Idle, and during a background sync.
- [ ] **Start time:** from the deploy to `Listening on` in `web.stdout.log`, and until the beatmaps are loaded.
- [ ] **MongoDB operations:** Atlas → the cluster → Metrics → Opcounters (reads, writes, updates, commands), Connections and
      Network, idle and busy. Fewer writes when nothing changes, and the `sessions` collection no longer grows with
      anonymous visitors (quirks 2 and 3 of the rewrite).
- [ ] **Answers:** p50/p99 latency and the share of 5xx from enhanced health.
- [ ] **Long-poll:** changes arrive in other open planners as quickly as before.
- [ ] **Discord:** each change posted once, slash commands answer within Discord's 3 seconds.
- [ ] Then **pick the instance size** on what was measured, possibly a t4g.micro (1 GB): `InstanceType=t4g.micro`, which
      replaces the instance (a minute or two of downtime and a new certificate request).

## Risks

- **No pause between "running" and "moved".** CloudFormation moves the origin address as soon as the new environment is
  created. A binary that installs fine but crashes or can't reach MongoDB still counts as created, and the old environment is
  then removed. The rehearsal is there to catch that; otherwise it's a fix and a new release, as Kotlin isn't coming back.
- **Setting names.** The Go platform hands the settings over as environment variables, where AWS only promises names like
  `[A-Z_][A-Z0-9_]*`, so the template uses `MONGODB_HOST` and the like, which `backend/src/config.rs` reads like Spring's
  relaxed binding. A setting added by hand later must use that form too, or it may never reach the planner.
- **The user the planner runs as.** The passwords hook gives the group `webapp` read access, the user Beanstalk's Amazon
  Linux platforms run the `Procfile` as. AWS doesn't document that name; the rehearsal confirms it. Without it, the planner
  stops at the start with "Can't read /etc/bnplanner/secrets.yml" rather than running without passwords.
- **`VersionLabel` left set.** While the stack names a version, every update of the stack puts that version back, whatever the
  releases deployed since. Empty it after the move (step 6) and after creating production.
- **Let's Encrypt** gives out at most 5 of the same certificate a week, and every new instance asks for one: the rehearsal,
  the move, a failed move, and a new instance type each count. Don't replace the instance more than twice in a week.
- **A few minutes of two backends.** Between steps 1 and 3 the Kotlin backend runs without its bot and jobs; while
  CloudFormation moves, both environments run and CloudFront may still reach the old one for up to `OriginTtl` seconds.
  Both use the same database, which is fine for reading and changing beatmaps, but a session made on one isn't known to the
  other.
- **The Discord endpoint is checked on save.** Saving the Interactions Endpoint URL fails while the planner isn't reachable
  or the public key is wrong; slash commands stay unanswered until it saves.
