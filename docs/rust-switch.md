# Switching to the Rust backend, and back

The steps for phase 9 of [the rewrite](rust-rewrite.md), for the `beta` stack (`bnplanner-beta`, `beta-bnplanner.greaper.net`).
Another stack works the same with its own names. Nothing here runs on its own: every step is a command you run or a button
you press.

## How it works

| | Kotlin (today) | Rust |
|---|---|---|
| Beanstalk platform | Tomcat 11 Corretto 21 on Amazon Linux 2023 | Go 1 on Amazon Linux 2023, only for nginx and the `Procfile`. The planner is a prebuilt binary. |
| Bundle | `backend/build/libs/bnplanner.zip`: `ROOT.war` and `.platform/` | `bnplanner-rs.zip` from [`backend-rs/bundle.sh`](../backend-rs/bundle.sh): `Procfile`, `bin/bnplanner`, `.platform/` |
| nginx → backend | `127.0.0.1:8080` | `127.0.0.1:5000`, the `PORT` the template sets |
| Settings | `mongodb.host`, `osu.clientId`, … as Java properties | the same keys as environment variables: `MONGODB_HOST`, `OSU_CLIENTID`, … |
| Memory settings | `Xms 512m`, `Xmx 1280m` | none |
| Passwords | Secrets Manager → `/etc/bnplanner/secrets.yml` (readable by Tomcat) | the same secret and file, readable by `webapp` |
| Certificate, CloudFront, security group | | unchanged |
| Discord slash commands | gateway (a connection JDA keeps open) | Discord POSTs them to `/v2/discord/interactions` |
| Beanstalk environment | `bnplanner-beta` | `bnplanner-beta-rs` |
| Deployed by | Release (a `v*` tag) → [`deploy.yml`](../.github/workflows/deploy.yml) | **Deploy (Rust)** by hand → [`deploy-rs.yml`](../.github/workflows/deploy-rs.yml) |

`BackendLanguage` in [`infra/planner.yml`](../infra/planner.yml) picks one. CloudFormation can't move an environment to
another platform in place (a new `SolutionStackName` replaces the environment, and a replacement needs a new name), so each
backend has its own environment name. Changing `BackendLanguage`:

1. creates the new environment next to the old one, running `VersionLabel`, with its own instance and fixed IP address,
2. points the origin address (`OriginRecord`) at the new IP address,
3. removes the old environment.

So the switch and the way back are the same one command, and if the new environment fails to start, CloudFormation rolls back
and the old one keeps running untouched. Both take 10 to 20 minutes. The application versions belong to the application
`bnplanner`, not to an environment, so the last Kotlin version stays there to go back to.

The two backends read and write the same MongoDB documents, so nothing is migrated either way. Sessions can't move between
them: everyone logs in once more after each switch.

## Once, well before

- [ ] **Apply the new template as it is**, with no new parameters, in a change set first. It must change nothing (all new
      parameters default to today's values):

  ```powershell
  aws cloudformation create-change-set --region eu-west-1 --profile admin --stack-name bnplanner-beta --change-set-name parameterized --template-body file://infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --parameters ParameterKey=CloudFrontCertificateArn,UsePreviousValue=true ParameterKey=MongoHost,UsePreviousValue=true ParameterKey=MongoUsername,UsePreviousValue=true ParameterKey=MongoPassword,UsePreviousValue=true ParameterKey=OsuClientId,UsePreviousValue=true ParameterKey=OsuClientSecret,UsePreviousValue=true ParameterKey=DiscordToken,UsePreviousValue=true
  ```

  ```powershell
  aws cloudformation describe-change-set --region eu-west-1 --profile admin --stack-name bnplanner-beta --change-set-name parameterized --query "Changes[].ResourceChange.[Action,LogicalResourceId,Replacement]" --output table
  ```

  Execute it only when the list is empty (or only shows `Backend` as `Modify` with `Replacement: False`), otherwise delete it
  and look at what differs. Add any other parameter the stack was created with to the list, with `UsePreviousValue=true`.

- [ ] **The Go platform's current name:** set `RustSolutionStackName` to the newest one.

  ```powershell
  aws elasticbeanstalk list-available-solution-stacks --region eu-west-1 --query "SolutionStacks[?contains(@, 'Amazon Linux 2023') && contains(@, 'running Go')]"
  ```

- [ ] **The application's version lifecycle** must not delete the last Kotlin version (Beanstalk console → Applications →
      bnplanner → Application versions → Settings). Off, or keeping at least the last 10 versions.

- [ ] **Rehearse on a throwaway environment**, about a week before. It proves the platform, the hooks, the passwords file, the
      setting names and the start, without touching the running one. Upload a version first (*Deploy (Rust)* with `upload`,
      see below), and use a copy of the database with everything that writes or posts turned off:

  ```powershell
  aws elasticbeanstalk create-environment --region eu-west-1 --profile admin --application-name bnplanner --environment-name bnplanner-rehearsal --solution-stack-name "64bit Amazon Linux 2023 v4.11.4 running Go 1" --version-label <rs label> --option-settings Namespace=aws:elasticbeanstalk:environment,OptionName=EnvironmentType,Value=SingleInstance Namespace=aws:ec2:instances,OptionName=InstanceTypes,Value=t4g.small Namespace=aws:ec2:instances,OptionName=SupportedArchitectures,Value=arm64 Namespace=aws:autoscaling:launchconfiguration,OptionName=IamInstanceProfile,Value=bnplanner-beta-backend Namespace=aws:autoscaling:launchconfiguration,OptionName=DisableIMDSv1,Value=true Namespace=aws:elasticbeanstalk:application:environment,OptionName=CERTIFICATE_DOMAIN,Value=beta-bnplanner-origin.greaper.net Namespace=aws:elasticbeanstalk:application:environment,OptionName=SECRET_ID,Value=bnplanner-beta/backend Namespace=aws:elasticbeanstalk:application:environment,OptionName=PORT,Value=5000 Namespace=aws:elasticbeanstalk:application:environment,OptionName=MONGODB_HOST,Value=<host> Namespace=aws:elasticbeanstalk:application:environment,OptionName=MONGODB_USERNAME,Value=<user> Namespace=aws:elasticbeanstalk:application:environment,OptionName=MONGODB_DB,Value=<copy of the database>
  ```

  It gets the default security group (port 80 open) and no address in DNS, so check it from the instance itself: Session
  Manager (EC2 console → the instance → Connect), then `curl -s localhost:5000/actuator/health`, `curl -s localhost/v2/session`
  (through nginx), `sudo ls -l /etc/bnplanner/` (owned by `root:webapp`, mode 640), `sudo tail -50 /var/log/eb-hooks.log` and
  `sudo tail -50 /var/log/web.stdout.log`. Its certificate request counts towards Let's Encrypt's limit (see Risks). Delete it
  afterwards:

  ```powershell
  aws elasticbeanstalk terminate-environment --region eu-west-1 --profile admin --environment-name bnplanner-rehearsal
  ```

## The day before

- [ ] **Shorter DNS time for the origin address**, so CloudFront follows the new IP address within a minute instead of five:

  ```powershell
  aws cloudformation deploy --region eu-west-1 --profile admin --stack-name bnplanner-beta --template-file infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --parameter-overrides OriginTtl=60
  ```

- [ ] **Upload the Rust version:** GitHub → Actions → *Deploy (Rust)* → Run workflow, on `rust-backend` (or a tag on it),
      environment `beta`, action `upload`, and approve it. It builds and tests `backend-rs/`, then only adds the bundle as an
      application version. The run's summary names it, like `rs-rust-backend-1a2b3c4-12-1`: the **rs label**.

- [ ] **Write down the Kotlin version running now**, the **Kotlin label** to go back to:

  ```powershell
  aws elasticbeanstalk describe-environments --region eu-west-1 --environment-names bnplanner-beta --query "Environments[0].[VersionLabel,SolutionStackName]" --output text
  ```

- [ ] **The Discord public key:** Discord developer portal → Applications → the planner's bot → General Information →
      Public Key. Not a secret, it goes into the `DiscordPublicKey` parameter.

## The switch

At a quiet moment. Tell the users they'll have to log in again.

1. **Stop the Kotlin bot and background jobs**, so they never run next to the Rust ones (each change would be posted to
   Discord twice, and both would sync from osu!). This restarts Tomcat, about a minute; the planner itself keeps working.
   The environment is removed in the next step anyway, so this change isn't kept anywhere.

   ```powershell
   aws elasticbeanstalk update-environment --region eu-west-1 --profile admin --environment-name bnplanner-beta --option-settings Namespace=aws:elasticbeanstalk:application:environment,OptionName=discord.enabled,Value=false Namespace=aws:elasticbeanstalk:application:environment,OptionName=osu.follow-events.enabled,Value=false Namespace=aws:elasticbeanstalk:application:environment,OptionName=osu.follow-groups.enabled,Value=false Namespace=aws:elasticbeanstalk:application:environment,OptionName=osu.background-sync.enabled,Value=false
   ```

   ```powershell
   aws elasticbeanstalk wait environment-updated --region eu-west-1 --environment-names bnplanner-beta
   ```

   From here until step 3, slash commands in Discord get no answer.

2. **Switch.** The passwords and every other parameter keep their values:

   ```powershell
   aws cloudformation deploy --region eu-west-1 --profile admin --stack-name bnplanner-beta --template-file infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --parameter-overrides BackendLanguage=rust VersionLabel=<rs label> DiscordPublicKey=<public key>
   ```

   What the template changes for the new environment, so nothing has to be set by hand in Beanstalk:
   - the Go platform instead of Tomcat, and no `Xms`/`Xmx` (the Go platform would refuse the Tomcat settings),
   - `PORT=5000`, where nginx sends the requests,
   - every setting under its environment variable name (`MONGODB_HOST`, `OSU_CLIENTID`, `LOGIN_WEBSITEURL`,
     `DISCORD_ENABLED`, …), with the same values,
   - `DISCORD_PUBLICKEY`,
   - `SECRET_ID` and `CERTIFICATE_DOMAIN` as before: the same secret (`mongodb.password`, `osu.clientSecret`,
     `discord.token`) in the same file.

   If it fails, CloudFormation goes back on its own and `bnplanner-beta` runs Kotlin as before. Turn its bot and jobs back on
   (step 1 with `true`) and look at the stack's events and `/var/log/eb-hooks.log` of the failed instance (it's in the
   environment's logs in CloudWatch until it's removed).

3. **Discord:** developer portal → the planner's bot → General Information → **Interactions Endpoint URL** =
   `https://beta-bnplanner.greaper.net/v2/discord/interactions` → Save. Discord sends a PING and a call with a wrong signature
   straight away, so this only saves once the Rust backend answers on the address (step 2 done, and up to a minute for the
   origin address). From then on Discord sends slash commands there instead of over the gateway. Then register the commands
   once for the whole application, with the bot token from the secret, from `backend-rs/`:

   ```powershell
   $env:DISCORD_TOKEN = "<bot token>"; cargo run --bin register-discord-commands
   ```

   This also removes the copies JDA registered in each server, so `/planner` shows once. Try `/planner register` and
   `/planner remove` in a test channel (`backend-rs/src/discord/README.md` has the details).

4. **GitHub:** Settings → Environments → beta → Variables: `BEANSTALK_ENVIRONMENT` = `bnplanner-beta-rs` (the stack's output
   `BackendEnvironment`). From now on *Deploy (Rust)* with `deploy` puts new Rust versions on it, and a `v*` tag no longer
   deploys anything: the Kotlin deploy stops at "Check the environment runs Tomcat". That includes the website, see Risks.

5. **Check it:**

   ```powershell
   curl.exe -s https://beta-bnplanner.greaper.net/v2/session
   ```

   ```powershell
   aws elasticbeanstalk describe-environment-health --region eu-west-1 --environment-name bnplanner-beta-rs --attribute-names All
   ```

   Then log in on the website, open the planner, change something and see it arrive in another browser (the long-poll), and
   see that a beatmap change is posted to Discord once.

6. **A few days later**, when going back is no longer likely: `OriginTtl=300` again, as on the day before.

## Watching it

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

## Going back to Kotlin, in one step

```powershell
aws cloudformation deploy --region eu-west-1 --profile admin --stack-name bnplanner-beta --template-file infra/planner.yml --capabilities CAPABILITY_NAMED_IAM --parameter-overrides BackendLanguage=kotlin VersionLabel=<Kotlin label>
```

That brings back `bnplanner-beta` on Tomcat with the Kotlin version, its bot and jobs on as the template says, and removes
`bnplanner-beta-rs`, in 10 to 20 minutes. Then, as soon as it runs:

- Discord developer portal: **clear** the Interactions Endpoint URL and save, so slash commands go over the gateway again.
  JDA registers `/planner` in each server again when it connects; remove the global one from step 3, else it shows twice:
  `PUT https://discord.com/api/v10/applications/<application id>/commands` with the body `[]` and the header
  `Authorization: Bot <token>`.
- GitHub: `BEANSTALK_ENVIRONMENT` = `bnplanner-beta` again.
- Everyone logs in again.

Afterwards `VersionLabel` can be set back to empty (`VersionLabel=""`), so the stack leaves the version to the deploys again;
that changes nothing on the environment.

To go back to an earlier **Rust** version instead, without changing platform: *Deploy (Rust)* goes back on its own when a
deploy doesn't come up healthy, and by hand it's one command (a minute of downtime):

```powershell
aws elasticbeanstalk update-environment --region eu-west-1 --profile admin --environment-name bnplanner-beta-rs --version-label <earlier rs label>
```

## Measuring afterwards

Compare with the same days of the week before the switch, and write the numbers into the Progress of [the rewrite](rust-rewrite.md).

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

- **No pause between "running" and "switched".** CloudFormation moves the origin address as soon as the new environment is
  created. A binary that installs fine but crashes or can't reach MongoDB still counts as created, and the old environment is
  then removed. The rehearsal is there to catch that; otherwise it's the 10 to 20 minutes of going back.
- **Setting names.** The Go platform hands the settings over as environment variables, where AWS only promises names like
  `[A-Z_][A-Z0-9_]*`, so the template switches to `MONGODB_HOST` and the like, which `backend-rs/src/config.rs` reads like
  Spring's relaxed binding. A setting added by hand later must use that form too, or it may never reach the planner.
- **The user the planner runs as.** The passwords hook gives the group `webapp` read access, the user Beanstalk's Amazon
  Linux platforms run the `Procfile` as. AWS doesn't document that name; the rehearsal confirms it. Without it, the planner
  stops at the start with "Can't read /etc/bnplanner/secrets.yml" rather than running without passwords.
- **The website after the switch.** Today the website is only deployed by the Release workflow together with the Kotlin
  backend, which now stops before deploying either. Until Release builds `backend-rs/` (phase 10), a website change needs the
  Release workflow changed first.
- **Let's Encrypt** gives out at most 5 of the same certificate a week, and every new instance asks for one: the rehearsal,
  the switch, going back, and a new instance type each count. Don't go back and forth more than twice in a week.
- **A few minutes of two backends.** Between steps 1 and 2 the Kotlin backend runs without its bot and jobs; while
  CloudFormation switches, both environments run and CloudFront may still reach the old one for up to `OriginTtl` seconds.
  Both use the same database, which is fine for reading and changing beatmaps, but a session made on one isn't known to the
  other.
- **The Discord endpoint is checked on save.** Saving the Interactions Endpoint URL fails while the planner isn't reachable
  or the public key is wrong; slash commands stay unanswered until it saves (or, going back, until it's cleared).
- **A Rust version written over by a tag.** The Kotlin deploy refuses an environment that isn't on Tomcat, and the Rust deploy
  one that isn't on Go, so neither can put its bundle on the wrong platform.
