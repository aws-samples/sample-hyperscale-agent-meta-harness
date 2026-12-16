# ham user guide

Use `ham`, the terminal app, to send one prompt to Cline, a coding agent that runs on AWS, and to collect the result.

> one prompt in the ham terminal app starts a remote loop of Cline coding agents on AgentCore that keeps running with the laptop closed and returns a pull request and an S3 zip of tested code

The product hosts one Cline session, records how Cline stopped, and delivers what Cline left. It does not run or judge the code.
Labels say "Cline reported done" when Cline says so; otherwise, "Cline stopped: <reason>".
The quickstart run with `--s3-only` returns an S3 zip.
A pull request comes back only when you target an allowlisted CodeCommit repository whose name the stage allows (default: `--repo cc:hamh-e2e-<name>`).

Example output in this guide is illustrative; the values are made up.

- Before you start
- Install
- What a run does
- Your first run
- Your settings
- The terminal app
- Your rules
- Choosing a model
- Watching a run
- When Cline gets stuck
- Reading the outcome label
- Getting your code
- Stopping a run and partial results
- Limits
- Troubleshooting
- FAQ

## Before you start

`ham` is the terminal app. AgentCore is Amazon Bedrock AgentCore, the AWS service running each session.
Cline and OpenCode are the two coding engines.
A run uses the engine you choose from start to end.
Cline is the default when you choose none.
See "Choosing the engine of a run".

The run continues while your laptop is closed. `ham` sends the prompt, shows progress, and downloads the result.
Models come from Amazon Bedrock only.

You need:

- **An AWS account.**
  - With the full setup, you deploy the stage into your own AWS account. Your credentials must be allowed to create IAM roles, normally through administrator access. Use a dedicated sandbox account.
  - With the client-only setup, you use a deployed stage named `direct`. The person who runs the stage gives you its endpoint URL and Region. The endpoint looks like `https://<api-id>.execute-api.<region>.amazonaws.com/direct`. The last part, `/direct`, is the stage name.
- **Access to the models.** Your AWS account needs access to invoke Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol, GPT-6 Astra, GLM 5.3, Claude Fable 5.2, GPT-6.2 Sol and GPT-6.2 Astra for runs in the stage's Region, `us-east-1` or `us-west-2`. Claude Fable 5.2 also needs a Bedrock data retention mode of your account in that Region that lets it run; `ham` keeps `provider_data_share` and `aws_review` as they are, and switches `default` or `inherit` to `provider_data_share` when a run agrees to share and your credentials belong to the stage's account; otherwise it switches nothing and the account owner sets the mode; see "Models that need provider data sharing" in docs/user-guide.md. In `us-east-1`, your account also needs access to invoke Claude Haiku 5.5, which only writes run names and tags and suggests a clearer wording of a prompt (prompt help); a stage in `us-west-2` has run names off and never calls Claude Haiku 5.5. Model access is separate for each AWS account. AWS requires the Anthropic first-time use case form once per AWS account, or once at the management account of an AWS organization, before the first call. You submit the form by selecting an Anthropic model in the Bedrock console model catalog or with `aws bedrock put-use-case-for-model-access`. Calls return `AccessDeniedException` while access remains pending, until the status is `AVAILABLE`. The first invocation of a model sold through AWS Marketplace starts its subscription. Your AWS account needs a valid payment method configured for AWS Marketplace purchases; see [Request access to models](https://docs.aws.amazon.com/bedrock/latest/userguide/model-access.html). The identity making that call needs `aws-marketplace:Subscribe` and `aws-marketplace:ViewSubscriptions`. After activation by one identity, every role in the account can invoke the model without those Marketplace permissions. Models that AWS does not sell through AWS Marketplace need no subscription. The stage's roles have no Marketplace permission. You make the first call with your own identity, for example in the Bedrock console playground in the stage Region. Some models need additional account-level access beyond the form and subscription. You contact AWS Sales for additional access if a model still returns `AccessDeniedException` after you meet the requirements. The run drops a refused model for the rest of the run and ends with "Cline stopped: the model provider failed" if every route is refused.
- The only tool you must already have is the AWS CLI, version 2 (plus git, or a zip download of this repository, to get setup.sh). Installing the client and the full setup need git on PATH. The full setup and `--update` also need a git clone; a zip download does not work for them. `--status`, `--doctor` and `--teardown` need neither git nor a clone.
- **An IAM identity in the same AWS account.** The same person grants you a role in the stage's own account. The API accepts only principals from that account. A session from another account is refused. The profile name does not matter. The account behind it does. The next subsection, [Which stage, and how you get in](#which-stage-and-how-you-get-in), shows the steps.
- **Credentials from an AWS CLI profile.** `ham` signs calls with AWS SigV4. It first uses `awsProfile`, the config's AWS profile setting. Without that setting, it reads `AWS_*` environment variables first. Then it tries `AWS_PROFILE`. Then it tries the default profile. Profiles can use static keys, `credential_process`, SSO, or assume-role. SSO and assume-role profiles need AWS CLI version 2.9.0 or later. See [Which stage, and how you get in](#which-stage-and-how-you-get-in).
- **A Region.** `ham` first reads `region` from the config file. Next it tries `AWS_REGION`, then the profile's Region.
- **`git` to get `setup.sh` and for `ham clone` and `ham push`.** The full setup runs from a git clone.
- **An allowed repository, only for `--repo` runs.** You use a CodeCommit repository whose name the stage's repository names cover (default: a name that starts with `hamh-e2e-`). A name that `--new-repo` makes, such as `hamh-e2e-new-<yyyymmdd>`, is covered under every rule, for the start and for `ham-admin repos allow`. It must share the stage's AWS account and Region. It must also be on the stage's allowlist. `--s3-only` needs no repository.
- **A terminal.** With no arguments, `ham` opens the full-screen app. Both stdout and stdin must be terminals. Otherwise, it prints lines.

If the profile has none of the four kinds of settings, the error text is:

```text
ham makes no network calls for credentials: use a credential_process profile, an SSO or assume-role profile (ham asks the AWS CLI, version 2.9.0 or later), static keys or the AWS_* environment variables
```

### Which stage, and how you get in

A stage is one deployed copy of the service. The service has one stage, named direct. Its API accepts only AWS identities from the stage's own AWS account. Identities from any other AWS account receive HTTP 403. The profile's name does not change this rule.

The profile name is free: any name works. ham, the terminal app, signs each call with the identity behind the profile. The stage sees that identity and never the profile's name. Pass the name with `setup.sh --profile NAME`. Or set it with `ham config set aws_profile NAME`.

Nothing in the repository grants access. The person who runs the stage is the person who deployed it. Ask that person for three things:

- A role in the stage's AWS account.
- The stage URL, which ends in `/direct`.
- The stage's Region.

ham signs with an ordinary AWS CLI profile. Four kinds of profile work: IAM Identity Center (SSO), assume-role, a program that prints credentials (`credential_process`), and static keys. Use the kind you already use for the AWS CLI. `my-stage` is only an example name. Replace each placeholder in angle brackets with the value the person who runs the stage gave you (the account id, the role name, the Region) or with your own value.

IAM Identity Center (SSO): make the profile with `aws configure sso` (see the [AWS documentation](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sso.html)). The `sso-session` section holds your sign-in portal address (`sso_start_url`) and the Region of your IAM Identity Center (`sso_region`). Before each working session, run `aws sso login --profile my-stage`, with your own profile name.

```ini
[profile my-stage]
sso_session = <sso-session-name>
sso_account_id = <stage-account-id>
sso_role_name = <role-name>
region = <stage-region>

[sso-session <sso-session-name>]
sso_start_url = <sso-start-url>
sso_region = <sso-region>
sso_registration_scopes = sso:account:access
```

Assume a role: this profile assumes a role in the stage's account from another profile. Replace `<role-arn>` with the ARN of the role you were given.

```ini
[profile my-stage]
role_arn = <role-arn>
source_profile = <profile-that-holds-credentials>
region = <stage-region>
```

On an Amazon EC2 instance, an Amazon ECS task or another place that has its own credentials, write `credential_source` in place of `source_profile`, for example `credential_source = Ec2InstanceMetadata`. If the source profile uses SSO, run `aws sso login --profile` with the source profile's name.

A program that prints credentials: a profile with `credential_process` runs a program that prints your credentials as JSON.

```ini
[profile my-stage]
region = <stage-region>
credential_process = <command that prints your credentials as JSON>
```

Static keys: a profile with an access key pair also works. Prefer credentials that expire.

```ini
[profile my-stage]
region = <stage-region>
aws_access_key_id = <access-key-id>
aws_secret_access_key = <secret-access-key>
```

The `AWS_*` environment variables work too.

For an SSO or assume-role profile, ham runs the AWS CLI itself. It runs `aws configure export-credentials --profile my-stage --format process`, which prints the credentials as JSON. ham reads them, keeps them in memory until about five minutes before they expire, and never prints them. The AWS CLI must be version 2.9.0 or later, the first version with this command. ham finds `aws` on your `PATH`. To use another copy, set the environment variable `HAMH_AWS_CLI` to its path. ham waits at most 30 seconds for the command. ham makes no network call of its own to get credentials. Static keys, `credential_process` profiles and the `AWS_*` variables never start the AWS CLI.

When your sign-in has ended, ham says what to run. For an SSO profile the message is `Run: aws sso login --profile my-stage`, with your profile name. If the AWS CLI is missing or older than 2.9.0, ham says so and points to the [AWS install page](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html).

ham picks the profile in this order: the profile in its config (`setup.sh --profile NAME` or `ham config set aws_profile NAME`); the `AWS_*` variables, when both the key id and the secret are set; the profile named by `AWS_PROFILE`; the default profile.

After the install, `ham doctor` prints `PASS identity` when the stage accepted your account. A 403 or `FAIL identity` means one of two things. The identity is outside the stage's account, or the credentials expired.

To use a stage in your own AWS account, run the full setup (see [Install](#install)). It deploys your own stage there. It builds the Cline binary from pinned source in your account. It needs nothing from any other account.

## Install

`setup.sh` is the single entry point for Hyperscale Agent Meta Harness.
It sits at the repository root next to `README.md`.
Run it yourself on your Mac or Linux machine.
You can run it again; completed steps are left alone.
If you use the alias `cah`, read [Moving from the earlier command name](#moving-from-the-earlier-command-name) at the end of this chapter.

The only tool you must already have is the AWS CLI, version 2 (plus git, or a zip download of this repository, to get setup.sh). Installing the client and the full setup need git on PATH. The full setup and `--update` also need a git clone; a zip download does not work for them. `--status`, `--doctor` and `--teardown` need neither git nor a clone.

Setup uses the shell tools that ship with macOS and Linux.
Run the full setup from a clean git clone.
It builds the commit it records.
A zip download supports the client-only setup.
Setup refuses to run as root.

### Choose full or client only

The first question is `What do you want to set up?`

1. **Full setup**, the default, deploys the backend in your AWS account and installs and configures `ham`.
   It creates AWS resources that cost money.
2. **Client only** installs and configures `ham` for a backend that already exists.

`--full` and `--client-only` skip this question.
`--yes` alone never chooses the full setup.
A run with `--yes` and neither mode option uses client-only setup.
A run with `--from`, `--build`, or `--endpoint` also uses client-only setup.

### Run the full setup

Run this command from the repository root:

```bash
./setup.sh
```

For a scripted full setup, use:

```bash
./setup.sh --full --yes --acknowledge-costs --profile <your-profile> --region <stage-region>
```

On a terminal, setup asks one numbered question at a time for each answer whose option you omit.
The titles read `Question 1: ...`, `Question 2: ...` in the order asked.
With `--full`, the AWS profile question is `Question 1` when you omit `--profile`.
The full setup asks at most four questions: the mode, the AWS profile, the Region and where to build.
If you choose Client only first and then answer the backend question with `No, deploy a stage into my own AWS account for me (full setup)`, the full setup asks at most five.
Besides the mode question, it asks for these answers:

- **AWS profile.** A numbered menu reads `~/.aws/config` and `~/.aws/credentials`.
  It offers the `AWS_*` credential variables when both keys are set.
  It never asks for a key or secret.
- **Region.** The default comes from the `ham` config, then `AWS_REGION`, then the profile's region line.
  The supported Regions are `us-east-1` and `us-west-2`.
- **Where to build.** This question appears only when your machine has `cargo`, `cargo-zigbuild`, `zig`, `node`, and `docker`.
  Choice 1 is the runner in your AWS account, the recommended route.
  Choice 2 is your machine.

Press Enter to take the answer in brackets.
Type `q` to stop.
Nothing is created before confirmation.

The runner is a CodeBuild project that builds and deploys in your account.
`--build-on runner` selects it and is the default.
`--build-on local` runs `scripts/deploy.sh` on your machine.
The local route also needs `cargo`, `cargo-zigbuild`, `zig`, `node`, and `docker` on PATH.
With `--build-on local`, your machine also needs a C compiler and linker named `cc` on PATH. On macOS, `xcode-select --install` installs one. On Linux, install `gcc` with your package manager. `setup.sh` does not check for `cc`, so a missing one appears as an error of the build.

Setup reads your caller identity, account, Region, Availability Zone names, and AgentCore zone identifiers through read-only AWS CLI calls.
An Availability Zone is a zone within an AWS Region.
The stage uses one zone.
Setup also reads the source commit and the stage's state.
It refuses placeholder values, unsupported Regions, and a dirty clone.

Use `--preflight-only` to read and report the account, zone, and commit without creating anything.
For a deployed stage, it reports what it finds and exits 0 without installing or configuring anything.

Use `--dry-run` to show what would happen.
It creates and writes nothing.
It runs no `ham` command.
Its AWS calls are read-only.

The plan has one line that starts with `run names:`.
It says whether Claude Haiku 5.5 writes a short name and tags for each run in your Region and suggests a clearer wording of a prompt before a run starts (prompt help).
It does so in `us-east-1` only.
In `us-west-2` run names are off, and each run shows a short label cut from the prompt; model tags and prompt help are off there too.
When all of the stage's stacks exist but the deploy did not finish, the plan says the stage is only partly deployed.
`./setup.sh --full` then deploys again, and the complete stacks stay as they are.

Setup shows the plan, grants, and costs before asking its one confirmation:

`Create these resources and start the deploy? [y/N]`

For scripts, supply both `--yes` and `--acknowledge-costs`.
In full setup, `--yes` without `--acknowledge-costs` exits 4 and creates nothing.
In full setup, `--no-input` without `--yes` exits 4 and creates nothing.
After confirmation, setup asks no further questions.

### What the full setup does

1. **Checks your account.**
   The screen says `Checking your account`.
   Setup reads your caller identity with `sts get-caller-identity`.
   It checks the account, Region, zone, source, and stage state.
   The source must be a clean git clone.
   The source commit is `HEAD`.
   A conflicting operation or a broken stage stops setup with exit 7.

2. **Shows the plan, grants, and costs.**
   The screen says `What setup will do`.
   It shows the account, caller ARN, operator, Region, zone, stage, source commit, build route, generated account file, and client installation.
   The operator is the identity the stage trusts for its admin routes and deploys.
   The stage name is `direct`.
   The next screens are `What this setup grants` and `What it costs`.
   The `What it costs` screen names the cost items without amounts.
   In `us-east-1` and in `us-west-2` the prices are the same: 1 AWS Network Firewall endpoint at $0.395 per hour, 1 NAT gateway at $0.045 per hour, 10 interface VPC endpoints at $0.01 per hour each and the NAT gateway's public IPv4 address at $0.005 per hour.
   Together they cost $0.545 per hour, $13.08 per day or $392.40 per 30 days before any run.
   The Network Firewall pricing page says standard NAT gateway per-hour and data processing usage charges are waived when the NAT gateway sits next to a Network Firewall in the same Region and networking path, as in this stage.
   With the waiver the total is $0.50 per hour, $12.00 per day or $360.00 per 30 days, and the public IPv4 address stays in both totals as a separate item under Amazon VPC pricing.
   The stage has three customer-managed KMS keys at $1 per key per month.
   Setup creates a `CDKToolkit` bootstrap stack with a fourth customer-managed KMS key in an account that has no CDK bootstrap stack.
   Data processing, CloudWatch Logs, S3, DynamoDB, ECR, CodeBuild minutes, AgentCore sessions and Bedrock tokens are extra.
   These example prices come from October 2026 and change, so you check the AWS pricing pages.
   The setup build stops after 4 hours (240 minutes), and setup prints progress every two minutes while each of its nine phases runs.

3. **Asks you to confirm.**
   Setup asks `Create these resources and start the deploy? [y/N]`.
   Approval starts the resource creation and deploy.
   Right after you confirm, setup takes the deploy lock of the stage, so no other deploy of the stage can start until this one ends.

4. **Installs the runner.**
   Setup installs `hamh-setup-runner` from `infra/setup-runner.yaml`.
   The runner stack contains an encrypted, versioned bucket, a CodeBuild project, and separate roles.

5. **Uploads the source archive and generated account file.**
   Setup uploads a git archive of `HEAD` and the account file as separate objects.
   Both uploads use SHA-256 checksums.
   The generated file contains your account, Region, zone identifiers, and credential identity.
   It leaves the committed `accounts.json` unchanged.
   If the account has no CDK bootstrap stack, a first build of the runner prints the bootstrap template.
   Setup checks its SHA-256 against the pin in your clone and creates `CDKToolkit` with your credentials.
   The bootstrap stack supplies the roles that CDK deploys use.

6. **Builds and deploys the backend.**
   Setup starts the build and follows it phase by phase.
   The nine phases are `inputs`, `fetch`, `toolchain`, `account-file`, `deploy`, `gomod`, `scanner-rules`, `client`, and `outputs`.
   The build installs the pinned toolchain from `tools.lock`.
   It fetches its tools from pinned sources and checks each one against a pinned checksum.
   A slow source of the zig toolchain is left after 60 seconds for another.
   It deploys with:

   ```bash
   scripts/deploy.sh --stage direct --azs 1 --fork-source build
   ```

   The Cline engine binary is compiled from pinned source.

7. **Fills the Go module store and publishes the scanner-kit rules.**
   The Go module store holds the modules used by the stage.
   The `gomod` phase fills it.
   The `scanner-rules` phase publishes the scanner-kit rules.

8. **Builds the client for three platforms.**
   The `client` phase compiles `ham` for `darwin-arm64`, `linux-amd64`, and `linux-arm64`.
   `darwin-arm64` is macOS on Apple silicon.
   The macOS executable has a valid code signature.
   The Linux executables are static.
   The `outputs` phase writes `SHA256SUMS` and `result.json` to your bucket.

9. **Downloads and checks the client.**
   Setup checks the SHA-256 of `result.json` against the value CodeBuild retains.
   It compares the result endpoint with the control stack's `V1ApiUrl` output.
   It downloads your platform's client from your bucket with `aws s3 cp` using your credentials.
   It checks the client's SHA-256 before installation.
   A result or endpoint mismatch exits 7 and installs nothing.
   The default installation path is `~/.local/bin/ham`.
   `--prefix DIR` installs to `DIR/bin/ham`.
   Setup creates the relative link `cah` to `ham` beside the installed binary.

10. **Writes the settings and runs the client checks.**
    Setup uses `ham config set` to write `api_endpoint`, `aws_profile`, and `region`.
    The settings file is `~/.config/ham/config.toml`.
    Setup runs `ham config migrate` when `~/.config/cah` holds settings and `~/.config/ham` holds none.
    Setup runs `ham models`, `ham rules init`, and `ham doctor`.
    These show the model list, initialize the client rules, and report client diagnostic results.

11. **Removes the runner.**
    After a successful setup, setup empties the runner bucket and deletes the runner stack.
    `--keep-runner` keeps the runner.
    The CDK bootstrap stack stays.

12. **Prints the summary.**
    The screen says `Setup summary`.
    It reports the endpoint, account/Region/stage, source commit, and each phase's state and seconds.
    It also reports the client path and SHA-256, retained resources, teardown command, and first command.

A full setup in `us-east-1` takes about 80 to 85 minutes. Runner installation and CDK bootstrapping account for about 4 to 5 minutes, deployment for about 60 to 67 minutes (including about 21 to 27 minutes for the Cline engine), and Go module store population plus client compilation for about 10 minutes. Timing depends on the Region and load.

The retained-resource field names `CDKToolkit` and the runner stack if you keep it.
The teardown command is `./setup.sh --teardown`.
Stage charges continue until teardown.

The summary gives this first command:

```bash
ham "Build a small command-line todo app in Python with tests" --s3-only --direct
```

### What the full setup grants and costs

The runner can assume the roles of the CDK bootstrap stack.
The bootstrap's CloudFormation execution role holds `AdministratorAccess`, the CDK default.
For 12 hours after each install, the runner role can assume those roles.
Treat the runner as an administrator of the account for that duration.
`HAMH_SETUP_AUTHORITY_HOURS` sets the duration to a whole number of hours from 5 to 72.
The build in your account may run 240 minutes. `HAMH_SETUP_BUILD_MINUTES` (30 to 480) changes that, and `HAMH_SETUP_BUILD_COMPUTE` (`large`, `xlarge` or `2xlarge`) changes the size of the machine. A longer build raises the least duration to the build's whole hours plus one.
After that duration, its role assumes nothing, whether the runner remains installed or is removed.
The bootstrap roles trust the whole account.
They stay in the account after the runner is removed because updates need them.

Only the installer and the runner role can write to the runner bucket.
The installer is the identity that runs `setup.sh`.
Anyone with `codebuild:StartBuild` permission for the runner's CodeBuild project acts with that authority until the duration ends.
Give that permission to no one else in the account while the runner exists.
Use a dedicated sandbox account.

The runner role writes its logs, build results, client files, stage objects, and stage parameters under `/hamh/direct/`.
It writes the stage's worker runtime endpoints and the scanner rules package in the stage's package repository.
It starts the stage's image-build project.
The runner role has no IAM permission of its own.
A permissions boundary limits the runner role itself.
That boundary does not limit what an assumed role does.

The deploy creates IAM roles, a VPC, a firewall, and the rest of the stage.
Your credentials must be allowed to create IAM roles.
This normally requires an administrator.
The local route runs the deploy on your machine with your credentials.
It installs no runner.

AWS bills these items to your account.
The idle cost of the default stage is in step 2 of [What the full setup does](#what-the-full-setup-does).

| Item | Charges |
| --- | --- |
| NAT gateway | Hourly and per GB while the stage exists. |
| Network Firewall endpoint | Hourly and per GB while the stage exists. |
| Interface endpoints | Hourly for each endpoint and zone. |
| AgentCore sessions | While a run's session is alive. |
| Bedrock calls | Tokens of the models a run uses. |
| CodeBuild | Build minutes for setup and every update. |
| Storage | S3, DynamoDB, KMS, and ECR. |
| Logs | CloudWatch Logs. |

Network resource charges continue while the stage sits idle.
Run `./setup.sh --teardown` to remove the stage.
Teardown takes about 20 to 40 minutes when AgentCore has no network interface in the stage's VPC, and about 50 minutes when AgentCore still holds its network interface.
Teardown prints a `still waiting` line every 3 minutes while a stack deletes.
AgentCore can hold network interfaces for up to 8 hours after its runtime is deleted.
Before it deletes the network stack, teardown says so when AgentCore holds an interface in the stack's VPC, because CloudFormation can wait about 20 minutes before it reports the network stack as failed.
Teardown then retains the network resources those interfaces hold, lists them as `RETAINED` with the commands that remove them by hand, and ends after about 50 minutes.
A second run, after AWS releases the interfaces, removes them.

### Resume, status, doctor, update and teardown

- **Resume:** Run `./setup.sh` again after Ctrl-C, a lost connection, or a closed laptop.
  An interrupted setup exits 6.
  Setup attaches to the build it starts and never starts a second one.
  The deploy lock, which records the build identifier, is stored in AWS, and the local receipt caches the identifier.
  For a deployed stage, setup points the client at its endpoint without deploying again.
  For a stage whose stacks all exist but whose deploy did not finish, `./setup.sh --full` deploys again.
  It installs the client from the downloaded copy if one is available.
  If no copy is available, use `--update`.
  It removes a leftover runner unless you use `--keep-runner`.

- **Status:** Run `./setup.sh --status`.
  It reports what is deployed, which build runs, the last setup result, and whether the client fits the stage.
  It exits 0 when nothing is wrong, 5 when the stage is broken or incomplete or the last setup failed, 6 when a build is running or the stage is being changed, 7 when the stage was deployed under the earlier names, and 8 when resources were retained.
  A stage whose stacks all exist but whose deploy did not finish reports `state=partial` and exits 5.
  A stage deployed under the earlier names reports `state=legacy` and exits 7, or `state=legacy-retained` and exits 8 when only a retained VPC or bucket of it remains.
  A `setting:` line names each of the two test settings that the stage runs and does not keep (`HAMH_SLICE_DEADLINE_S`, `HAMH_TEST_STORAGE_REFUSAL`), or says that setup could not tell.
  Its `research:` line names the research provider the stage uses. When no Tavily key is stored, the line says that search goes to AgentCore Web Search and page fetch is off, and names `python3 scripts/research-key-put.py --stage direct`, the command that stores one.

- **Doctor:** Run `./setup.sh --doctor`.
  It reports `PASS`, `WARN`, and `FAIL` checks for the AWS CLI, stage, endpoint, research provider, leftover runner, and the client's own doctor.
  It checks one client and names it on a line `Client checked: <path> (ham vN.NN)` before that client's doctor lines. The client is the one in `--prefix` when you give it; else the one in the folder the setup of this stage installed it in, as the receipt records it, when that folder holds this system's client; else the first `ham` the PATH finds, when that one is this product's client (a later `ham` on the PATH is not looked for); else `~/.local/bin/ham`. With two installs on one machine, the line shows which one the versions check speaks about, and `./setup.sh --status` names the same client on its `client:` line.
  A `WARN client` line appears when the receipt's folder holds no client of this system, and when another `ham` starts first on your PATH than the client checked; `--status` prints the same words on a `warning:` line. Neither changes the exit code.
  For a stage whose deploy did not finish, the stage check fails and names `./setup.sh --full` as the way to finish it.
  For a stage deployed under the earlier names, the stage check fails with the same sentence as `--status`.
  Each of those two test settings that the stage runs is a `WARN setting` line.
  Its research check is a `WARN` with the words of the `research:` line when no Tavily key is stored, and it changes no exit code.

- **Update:** Run `./setup.sh --update`. It is the one way to update both the backend and the client, and it works from a fresh clone. It builds and deploys `HEAD` from this clone. Use `--revision` to select a full 40-digit commit identifier. `./setup.sh --update --revision <sha>` exits 2 when the commit is older than the rename. It also lets an update go ahead when the stage records a commit that your clone does not hold and whose `VERSION` is not lower
  than the clone's. It also exits 2 for a commit whose release cannot keep the stage's settings. A release can change the default of a setting your stage follows. When taking the new default would replace the Instances machines, delete log events or remove something, the update keeps the value the stage runs and replaces nothing. The plan names such a setting before anything is installed, for example `setting: HAMH_INSTANCES_TYPES=m7g.4xlarge (the stage
  keeps m7g.4xlarge; this release's default is m7g.4xlarge,m6g.4xlarge, ...: export HAMH_INSTANCES_TYPES=default to take it)`. The stage keeps that value in later updates too, until you export another value or `HAMH_<NAME>=default`. A new default that replaces and deletes nothing is taken. A retry of an update that did not finish carries on what you exported for it, and the plan names what that replaces. When the stage's record was written by an earlier
  release and cannot say whether that update was given the new default, setup stops with exit 7 before it installs anything and names the exports that answer it. When the stage already runs the commit, the plan says `the stage already runs this commit`, setup only gets the client, and active runs do not stop it; `--force-deploy` deploys anyway. When the stage records another commit that has the same source tree, the plan says `the stage already runs this
  source tree` and names the commit of the record. A release that changes no file the stage runs still gives the backend its version: the update writes the stage's release label, one parameter, without a deploy, and the plan says `label: the backend reports vA and will report vB`. Afterwards `ham doctor` shows the two versions as equal. The plan of an update that deploys names the label as well: `label: the backend reports vA and will report vB after the
  deploy`. A deploy sets the label to the version it deploys, also when that version is older than the label the stage holds, and the plan then says that this clone's VERSION is older. A commit older than the one the stage runs stops the update with exit 7, and the message names `git pull`; `--revision` deploys an older commit on purpose. When the stage records a commit that your clone cannot place (it does not hold the commit, for example because the
  repository's history was started again), setup compares the two `VERSION` values (`N.NN`, each part as a number): a lower recorded one goes ahead, and the plan says so (a VERSION orders releases only; if the stage was deployed from your own fork or from commits that you did not publish, check the `order:` line before you answer the question). A higher recorded one says that your clone is older than the stage and names a new clone or `git pull`. The same
  one, or one that cannot be read, stops the update with exit 7, and the message names `--revision` first and then a new clone of the repository. When you are not the operator that the stage records, the plan shows `operator: <old> -> <new>`, and the update needs `--change-operator`. One deploy of the stage runs at a time: an update that finds the deploy lock held by another setup stops with exit 7 before the confirmation and names the holder. Active runs
  stop `./setup.sh --update` before anything is installed or built. Setup stops with exit 7 and lists the active runs. The stage is unchanged and no runner was installed. If a run starts after setup's check and the update changes the worker runtime, the build refuses it with exit 7 too. Setup then removes the runner, and the stage is unchanged. Setup also removes the runner when the build fails in one of its first four phases (inputs, fetch, toolchain or
  account-file), which run before the deploy. If setup cannot remove the runner, it says so, and the runner stays installed. When the deploy refuses before it changes anything, setup prints `The stage is unchanged.` with the action, removes the runner it installed, and exits 7 when waiting cures the refusal or 5 otherwise. After a failure in the deploy or in a later phase, or when the build leaves no result, the stage may contain partial deployment changes.
  The runner then stays installed for the retry, and its role can assume the CDK roles until its authority window ends, 12 hours after the install by default. You cancel active runs with `ham cancel <runId>` or wait until they end, and then run `./setup.sh --update` again. `./setup.sh --update --wait-for-runs MINUTES` (1 to 1440) waits for the active runs of every user of the stage instead. While setup waits, a run you start with `ham` waits in the stage's
  queue by default. The start line still reads `started run <runId>`. `ham` prints `ham: the stage is being updated; the run waits in the stage's queue and starts after the update` on stderr, adds `"waitsForUpdate": true` to the JSON start line with `--json`, and shows the same notice without `ham: ` in the TUI. An older `ham`, a `ham` with `run.wait_for_stage_update` off, or a script that omits `duringUpdate=wait` still gets HTTP 409: `This stage is being
  updated, so it starts no new runs. Try again in a few minutes.` Setup never cancels a run, and a run that waits for a person's answer counts as active. At the limit, setup releases the deploy lock and exits 7 with `No deployment or client change was made. No run was cancelled.` Setup says that the lock is released only after it has deleted it. When setup cannot release the lock, for example after your AWS sign-in ran out, it prints `could not be released`
  and the way out, and the stage starts no new runs until 30 minutes after the lock's last write. The stage also starts no new runs while the update deploys. Queued runs start on the new version after the deploy finishes, in the order the stage queues them. If the update fails or is stopped, they start on the version the stage still runs once the lock is released or expires. The stage stores a queued run with the time of your start as its start time, a time
  that has already passed, and marks it as waiting for the update. The run-session of an earlier release reads only that start time: it starts the run at its next look, without waiting for the update and without keeping its place in the queue. This happens while the update that first brings the queue is deploying (the control stack is updated before the orchestration stack), and on a stage moved back to an earlier release that has held runs (`--start-at`,
  `--after`). A stage moved back to a release without held runs starts no queued run: cancel such runs with `ham cancel <runId>` first. The build keeps the stage closed by itself while it deploys, also when setup stops following the build: after Ctrl-C, a closed terminal, a sign-in that ran out or a laptop that sleeps. The stage starts runs again as soon as the deploy has finished: the build writes that into the lock and goes on to make the client, also
  when setup has stopped following it. Setup then prints `the deploy has finished: the stage starts runs again while the build goes on`. The build fills the Go module store after the deploy. A release that adds Go modules to the store uploads them then, which takes some minutes: a run that starts before the build has ended and asks for one of them does not find it. If the build cannot write that, the stage starts runs again when setup sees the build end
  (the next `./setup.sh --update` after setup has stopped following it), or 30 minutes after the last write of the lock. Add `--allow-active-runs` to `./setup.sh --update` to skip the early active-run check. The update then goes ahead while runs are active, also when it changes the worker runtime (see the active runs below). Add `--allow-new-runs` as well to let the stage keep starting runs while the update deploys. Such an update keeps the worker runtime:
  one that would change it stops with nothing deployed, and `--wait-for-runs MINUTES` is the way to run it. If such an update stops while its build runs, `./setup.sh --update` attaches to that build with or without the two options, and the stage keeps starting runs while the build deploys. When the deploy of such an update has finished, setup prints `the deploy has finished: the stage kept starting runs (--allow-new-runs), and the build goes on`. A run that
  starts during the update runs under it like the active runs, and `ham pull <runId> --snapshot` downloads the latest saved copy of its work. This option belongs to `--update`; any other command stops with exit 2. What happens to active runs during an update (issue 1247):
  - A plain `./setup.sh --update` that changes the worker runtime (a new worker image, or a changed runtime setting such as the tool layer) still stops with exit 7, or the build refuses with `reason=guard`, while runs work. This changes after a check of the new rule on a test stage, in a later release.
  - With `--allow-active-runs`, the update goes ahead while runs are active. It neither waits for them nor cancels them. Each keeps the worker version its first session started on until it ends.
  - A run that starts after the update uses the new worker.
  - A run on an older worker gets from the stage only what that worker reads. When it needs a feature that worker cannot take, the run screen shows once: "This run's worker is older than the stage: it cannot take <what>. The run goes on without it." Today that is only the repair of secret findings, for a worker older than release 5.61: such a run is not repaired, and the run card's `Repair` row reads `session <n> was not started: the run's worker is older than the stage and cannot take the repair of secret findings`, and it ends as it would with `run.secret_repair` off.
  - A run that waits to start (with `--start-at`, with `--after`, or in the stage's queue during an update) whose request the older worker cannot read waits until the new worker serves it, as a held run waits for an update. A run whose session is already starting tries again for about five minutes; then that session counts as lost, and a new one starts.
  - The deploy lists each active run with its pin and, once the run's first session started on this release or later, its worker protocol: `deploy: run <id> is pinned to v<N> (version <N>, worker protocol <P>)`. `ham runs` and the run detail do not show the worker protocol yet.
  - With `--allow-active-runs`, the update still refuses in these cases, and nothing is changed:
    - `DEPLOY-REFUSED reason=guard wait=yes ... run <id> is pinned to v<N>, whose worker the stage can no longer serve; wait until it ends, then deploy again`: the run's worker image is gone from the stage's repository (it keeps the newest 30), its worker protocol is not recorded and no record of its worker names one, the records of the workers of the runs on that version name different protocols, those records could not be read, it is older than release 5.54, or it is newer than the release you deploy.
      A refusal of several runs names each, with its version and the reason: `... N running runs are pinned to worker versions the stage can no longer serve: run <id> on v<N> (<reason>); ...`.
    - `DEPLOY-REFUSED reason=pin-unknown wait=no ...`: a running run's record could not be read, so the deploy cannot tell which worker to keep. Deploy again when the record can be read.
    - With `--allow-new-runs` as well, an update that changes the worker runtime stops as before.
  - A run whose first session started on a release that recorded no worker protocol (release 5.54) keeps working through the update when the stage holds a record of its worker (issue 1383): the protocol parameter of its version, or what its worker wrote itself into the stage bucket, the `versions.protocol` of a session's `summary.json` or the header of a transcript chunk. The deploy prints `deploy: worker protocol <P> of v<N> on <runtime> learned from ...` and records that protocol for the version before `live` moves, once and create-only.
    Until such a run's next session records that protocol on the run, a `ham say <runId> <text> --model <id>` to it is accepted, but the run never switches: its worker predates model switches, so it sets the switch aside, and the message goes out on the model the run is on; from that next session on, the service refuses such a message with `no-model-switch`.
  - With `--allow-active-runs`, an update that may change the worker runtime (a new worker image, a rebuild of the Cline binary, or a stage whose commit setup cannot compare) makes the same judgement with your credentials before it takes the deploy lock, installs the runner or builds anything, in `--dry-run` too. A run the stage can serve gets an `ok` line, and the plan says `guard: the active runs were checked before the lock and the build`. A run it cannot serve ends the update with exit 7, naming each such run with its version and the reason, and nothing is changed.
  - `--wait-for-runs MINUTES` is the way to make an update wait for the active runs anyway.
  When the build's deploy meets active runs, it prints one `deploy: run <id>` line per running run, saying what the new worker runtime version does to that run's pin; the log of the run holds them, and the screen shows them with `--verbose`, or always with `--build-on local`. A second machine needs
  `--update` to obtain a client. When the stage already runs the commit of that clone, the update only gets the client. An update takes about 30 minutes when it reuses the Cline binary from the earlier build, and about 21 to 27 minutes more when the Cline binary must be rebuilt. After an update whose
  build this machine followed, the receipt keeps the seconds of each build phase, and the plan of the next update of the same kind says `duration: about N minutes, from the phases of the last update of this stage on this machine (<date>): <phase> N s, ...` in place of the range. `--update` and
  `--full` exit 7 before they create anything when the stage was deployed under the earlier names; the earlier stage keeps running. See [Moving from the earlier command name](#moving-from-the-earlier-command-name).

- **Teardown:** Run `./setup.sh --teardown` to delete the stage and runner.
  It runs on your machine with your own AWS credentials.
  It installs nothing, starts no build and opens no authority window.
  Download the results you want with `ham pull <runId>` first; teardown deletes the stage's results bucket and run table.
  It needs no git clone; the helper files of a zip download are enough.
  It needs an AWS CLI that has the AgentCore commands, and an older one stops it with exit 1 before it deletes anything.
  You confirm once at `Delete these resources? [y/N]`.
  `--yes --acknowledge-teardown --account-id <account id>` skips the question. `--dry-run` prints the plan and changes nothing.
  Without `--account-id`, the form `--yes --acknowledge-teardown` exits 4 before it reads or deletes anything.
  A stack belongs to the stage only when its name starts with `hamh-direct-` and it has both tags: `project=hyperscale-agent-meta-harness` and `stage=direct`.
  The plan names every stack, bucket, repository, log group and parameter it deletes. It deletes only what you confirm.
  It deletes the research secret right after its stack, without a recovery window. This lets a deploy in the same account and Region reuse its name.
  Run it as the identity that ran setup. Only that identity can empty the Go module store.
  Network resources held by AgentCore network interfaces are retained and listed as `RETAINED`, with the commands that remove them by hand.
  They are never counted as zero resources.
  AgentCore can hold the interfaces for up to 8 hours after its runtime is deleted. Run `./setup.sh --teardown` again after AWS releases them to remove those network resources.
  Measured releases took about 3 hours in one account and 30 to 60 minutes in another.
  `--network-wait-minutes N|full` makes teardown wait for the release instead. N is 0 to 480 minutes, `full` is 480, and 0 is the default; `HAMH_SETUP_NETWORK_WAIT_MINUTES` sets the default.
  When only those network resources are left, the run names the interface, prints the command that runs teardown again, and exits 9.
  If you deployed the stage again meanwhile, the plan of that run lists the new stage too and asks before it deletes: answer `n` to keep it.
  The CDK bootstrap stack with its bucket and repository, the client, the receipt and the setup logs stay and are named on `kept:` lines.
  KMS keys and secrets that CloudFormation scheduled for deletion are named on `pending:` lines with their dates (year, month and day).
  A stack that stays, a retained resource, any other resource of the stage that is left, a runner that cannot be removed, a failed step, or a failed read gives exit 8, unless nothing but the network resources held by AgentCore is left: that gives exit 9.
  Teardown makes one plan for every generation it finds, and the plan header names the generations it covers.
  `--only legacy` limits the plan to a stage deployed under the earlier names, and `--only current` limits it to a stage under the current names.
  A failed or denied read of either generation makes the run incomplete and gives exit 8.

### Update with ham update

`ham update` updates the backend and then `ham` to the newest version on the main branch of the public repository.
It runs the same `./setup.sh --update`, from a copy of that version that it fetches for you.
The terminal app shows a notice when the repository holds a newer release (see "The update notice").

```bash
ham update --check   # your versions, the newest version and the changes between; changes nothing
ham update           # asks once, then updates; an update that deploys waits for your active runs to end first
ham update --yes     # the same without the question (for scripts)
```

- `--check` prints `ham vX`, `backend vY`, the newest version with its commit, and the lines of `CHANGELOG.md` between. `--check --json` prints the same as one JSON object. A check leaves nothing in your download folder: it reads the commit in a folder of its own under your temporary folder (`TMPDIR`, else the system's) and removes that folder again, or reads the copy that an earlier update kept of the same commit in your download folder and writes nothing there. So `ham update --check` works from any folder, also one you cannot write, such as `/usr/bin` where a session started by SSM begins. An update that goes ahead needs a download folder it can write (see below), unless that earlier copy of the same commit is already there.
- The update asks one question. Without a terminal it needs `--yes`, else it stops with exit 4 and changes nothing.
- It never cancels a run. Before an update that deploys, it waits while one of your runs is active and prints the run ids and the minutes left every 30 seconds. A run that waits for your answer is marked; answer it with `ham say`.
- An update that deploys nothing on the stage waits for no run. That is a release that changes no file the stage runs, whose update writes the version label alone, and an update that only installs a newer `ham`. Setup decides whether an update deploys, from the stage's own record. So when one of your runs is active, `ham update` first asks that setup for its plan, and says so in one line before it asks: setup reads your AWS account, changes nothing and takes about 20 seconds. When the plan says that nothing is deployed, `ham update` says so, names your runs and runs setup at once; the runs go on, and the stage keeps starting runs. Any other plan keeps the wait, and so does a plan that setup could not give, which `ham update` says in one line. Setup decides again when it runs.
- The wait lasts at most 60 minutes. `--wait <minutes>` changes the limit (1 to 1440), and `--no-wait` waits for no run: an update that deploys then stops while a run is active, after setup's plan (about 20 seconds) when the run is yours, and an update that deploys nothing goes ahead. When the wait ends with runs still going, `ham update` stops with exit 7 and makes no deployment or client change. Ctrl-C during the wait stops it with exit 4.
- Before an update that deploys, `ham update` first waits for your own active runs. A run that waits to start (with `--start-at`, with `--after` or in the stage's queue) does not hold it up: the stage starts it after the update. It then runs `setup.sh --update --prefix <folder> --yes --wait-for-runs <minutes>` with the minutes left of its limit, rounded up and at least 1. Setup waits that long for the runs of everyone on the stage, so one limit covers both waits. While setup waits and while it deploys, the stage starts no new runs. With `--no-wait`, `ham update` passes no wait, and setup stops with exit 7 at once when anyone's run is active. The update that first installs this behaviour can still let a new run start.
- An update that goes ahead clones that commit into your download folder as `ham-update-<first 12 characters of the commit>`, and the copy stays there: the messages of the update name it for the commands that follow. The download folder is the one you set with `download_dir` or `HAMH_DOWNLOAD_DIR`, else the folder you run `ham` in. When that folder cannot be written, `ham update` stops before it changes anything, with exit 1 and one line that names the folder and how to choose another (`ham config set download_dir <folder>` or `HAMH_DOWNLOAD_DIR=<folder>`). A copy of the same commit that an earlier update kept there is checked and used where it is, so that update makes nothing new in the folder and goes ahead even when the folder cannot be written. With `[[backend]]` tables it still needs a folder it can write, for the backends' config folders. An update that is up to date, that is refused or that you do not confirm leaves no copy, like a check. Until then the commit is in a folder `.ham-update-<numbers>` of your temporary folder, which `ham` removes. A `ham` that you stop with Ctrl-C before the update goes ahead, or that is killed, leaves that folder. The next `ham update` or `ham update --check` with the same temporary folder removes it, and it is safe to delete; such a folder that an earlier `ham` left in the download folder goes the same way. `ham` checks that the copy holds exactly the commit it showed you, with no changed or extra file. A copy that fails the check is named and left alone; move it aside and run again.
- It then runs that copy's `setup.sh --update --prefix <folder> --yes --wait-for-runs <minutes>` (without the wait option under `--no-wait`), where `<folder>/bin` holds the `ham` you ran. Setup deploys the backend first, then installs the new `ham` and keeps the previous one beside it as `ham.prev`. Setup's own exit code is `ham update`'s; on exit 6 it prints the command that follows the running update. Setup ends with exit 3 when `ham` is installed and `ham doctor` found a problem, and with exit 8 when it is done and could not remove its runner. The update itself took effect in both cases, so `ham update` says what setup reported and still checks both versions; the exit code stays setup's unless a check fails. When setup stops with exit 7 because the stage records a commit that this clone cannot place, `ham update` names the folder of the clone: run the command that setup's message names there, for example `./setup.sh --update --revision <commit>`; running `ham update` again fetches the same clone and stops the same way.
- Afterwards `ham` and the backend must report the new version. When the new `ham` reports another version, `ham update` puts the previous `ham` back and exits 3; the backend is not rolled back. `Updated: ham vN.NN | backend vN.NN.` is the line of a finished update.
  A release that changes no file the stage runs deploys nothing, and its update writes the version label of the backend alone, so the backend reports the new version within a minute and `ham update` ends with that line. When the backend still reports an older version after the wait, `ham update` says so and exits 3. After a setup that ended without an error it says that the backend should have reported the new version; after setup's exit 3 or 8 it says what setup reported. It names what to do in both cases: run `ham doctor` to look again, and, if the older version stays, run `./setup.sh --update --force-deploy --prefix <folder>` in the folder of the copy, with the same folder that `ham update` gave setup.
- It never moves a version back: a backend or a `ham` newer than main stops it with exit 7. For a backend that runs a version main does not have (a release label that a withdrawn release or a test left behind, say), `ham update --check` and the message name one command that sets it: `In a clone of main, run: ./setup.sh --update --revision <main's commit> --force-deploy --profile <profile> --region <Region> --prefix <folder>`, with the profile and the Region of your `config.toml`, the folder whose `bin` holds the `ham` you ran, and `--stage <name>` when your stage URL names a stage other than `direct`. The commit is named because a stage that runs a commit newer than main's stops a plain deploy of main. A backend that reports no version stops it too; use `./setup.sh --update` from a clone then.
- The setting `update_source` names the repository: an `https://` URL or a `file:///` path to a mirror. The word `off` turns `ham update` off; it then makes no network call and exits 2. `ham config unset update_source` returns to the public repository.
- `ham update` runs from a shell.

#### Update several backends

With `[[backend]]` tables in `config.toml` (several backends, or one backend written as a table), `ham update` updates every backend, one after the other, then `ham` (issue 1270). A `config.toml` with only top-level keys is updated as above.

- `--check` reads each backend in config order and prints one line for each, for example `  work: backend v5.41: update to v5.42`, `  spare: backend v5.42: up to date`, `  lab: not read: sign in needed: ...` or `  old: would stop: <why>`. A backend that does not answer reads `not read`, with the words `ham runs` gives it. Then come the newest version, the changes from the lowest version among `ham` and the backends that answered, and a last line that says what `ham update` would do.
- `--check --json` prints one object with `client`, `newest`, `commit`, `tree`, `source`, `updateAvailable`, `changes` and `backends`: one object per backend in config order with `backend` (the alias), `version` (`null` when it was not read), `updateAvailable`, `refusal` and `error` (each `null` when there is none). The top-level `updateAvailable` is true when `ham` or any backend would update.
- Setup updates one stage, and it finds that stage in the top-level keys of its config file. So each backend gets a config folder of its own beside the copy of the commit, `ham-update-<first 12 characters of the commit>-backends/<alias>/`. Its `<alias>/ham/config.toml` holds only that backend's `apiEndpoint`, `awsProfile` and `region` (file mode 0600). Its `<alias>/ham/setup` links to your own `<config folder>/ham/setup` when you have one, so setup's receipts stay where they are. Setup runs with `XDG_CONFIG_HOME` set to that folder. `ham update` writes nothing in your config folder and never writes your `config.toml`.
- The plan lists each backend's step and the client's, and one question covers them all.
- Then each older backend in turn, in config order: the wait for your active runs on that backend (setup's plan first when one is active, as above), then that copy's `setup.sh --update` with the backend's folder. The wait limit (`--wait`, 60 minutes by default) is each backend's own. A backend that is not updated does not stop the others. That is a backend whose runs still go at the end of its wait, one with a run of yours under `--no-wait`, one whose setup refused the update, and one that was not read (a sign-in that lapsed, an address that does not answer). No run is cancelled. Ctrl-C during a wait, or a setup that ends with exit 4 (cancelled), stops the update there, and no further backend is updated.
- Setup installs `ham` with each backend it updates, from the one commit. When no backend is older and `ham` is, setup runs once, with the folder of the first backend that answered. `ham` is checked once, after the last setup that took effect, and each backend's version is read after its own setup. A setup takes effect when it ends with 0, 3 or 8. A setup that stopped before the update (exit 7), was cancelled (exit 4) or failed installed no `ham`, so after such setups alone `ham` is not checked and the summary says `ham: vX, not updated`. It says the same when no setup ran because no backend could be updated.
- Before the first setup, `ham update` keeps a copy of the `ham` you ran as `ham.before-update` in the backends folder, with its SHA-256 in `ham.before-update.sha256` beside it. Each setup keeps only the `ham` it replaces as `ham.prev`, so after two setups `ham.prev` can be the first setup's `ham`. When the new `ham` does not report the newest version and `ham.prev` is not the `ham` you ran, `ham update` puts that copy back, but only while its SHA-256 is still the one it had.
- At the end `ham update` prints one line per backend, for example `work: backend v5.41 -> v5.42`, `spare: up to date (v5.42)` and `lab: not updated: sign in needed: ...`, one line for `ham`, and `Updated: ham vN.NN | backends vN.NN.` only when every backend and `ham` report the newest version.
- When setup wrote another `api_endpoint` or `region` into a backend's folder than its table holds (a stage that moved), the summary names the backend, your table's value and the new one. Edit that `[[backend]]` table yourself; `ham update` changes nothing in your file.
- Exit codes: 0 when every backend and `ham` report the newest version, except that a setup that ended with 3 or 8 makes that code the exit code then, the first such code, as the update of one stage passes setup's code through; the code of the first setup that failed, as setup gave it; 4 after Ctrl-C or a cancelled setup; 3 when a check of a version failed after a setup that took effect; else 7 when at least one backend was not updated or not read, also when its setup stopped with exit 7.

### Client only

The client-only setup installs and configures `ham` for a stage that already exists.
You can use a stage someone else runs or one you deployed earlier.
You run `./setup.sh --client-only` with a `ham` program built with `--build`, supplied with `--from <directory>`, or already installed in the install directory or on PATH.
This setup creates no AWS resource.
It needs the AWS CLI only for SSO and assume-role profiles.
The full setup builds the client inside your AWS account and downloads it for you.

#### Choose how to get the binary

A client-only setup installs a `ham` that you supply or build.
The full setup builds it in your account and downloads it for you.

| Option | Use it when |
| --- | --- |
| `--from DIR` | A directory holds `ham` and `SHA256SUMS`. |
| `--from FILE --sha256 HEX` | You have one `ham` file and its SHA-256. |
| `--build` | You want to compile from a repository checkout. |
| none | A `ham` is already on your PATH. |

Without these options, the script also looks in `PREFIX/bin` and on PATH.
If it finds no binary on a terminal, it asks where `ham` comes from, as the second step of "What setup.sh does" describes.
With `--yes`, `--no-input` or no terminal, it stops with exit code 1 and the message `there is no ham binary to install`, and lists your choices.
You cannot combine `--from` and `--build`.

The directory can contain output from `scripts/build-macos-driver.sh`, the macOS cross-build script.
That script builds `ham` on a Linux build host.
A checksum mismatch is refused.
For a single file, `--sha256 HEX` needs 64 hexadecimal characters.

`--build` needs the Rust toolchain.
The repository pins Rust 1.98.1 in `rust-toolchain.toml`.
rustup installs that version on first use.
The build also needs a C compiler and linker named `cc` on PATH. On macOS, `xcode-select --install` installs one. On Linux, install `gcc` with your package manager.
Run setup from a repository checkout when using `--build`.
`ham` does not use `HAMH_AWS_PROFILE`, which picks the account entry for the deploy tools and the stage's service programs. If its exported value names no `accounts.json` entry, `cargo build` exits with 101. Run `unset HAMH_AWS_PROFILE` before `./setup.sh --build`.
It compiles with:

```bash
cargo build --release --locked -p ham --bin ham
```

#### Run setup.sh

Start with a dry run:

```bash
./setup.sh --dry-run
```

This shows the plan without writing anything.
It runs no `ham` command.

Here are two setup examples:

```bash
./setup.sh --client-only --build --endpoint https://abc123xyz.execute-api.us-east-1.amazonaws.com/direct --profile my-profile --region us-east-1
./setup.sh --client-only --from /path/to/macos-driver --endpoint https://abc123xyz.execute-api.us-east-1.amazonaws.com/direct --profile my-profile
```

The example endpoint is made up.
Get the real endpoint from the person who deployed the stage.
It is `V1ApiUrl`, the stage URL output, from `hamh-direct-control`, the CloudFormation stack.
The endpoint must start with `https://`.

These options control setup:

- `--client-only` installs and configures the client for a stage that already exists.
- `--prefix DIR` installs to `DIR/bin/ham`.
  `DIR` must be an absolute path.
  The default is `$HOME/.local`, giving `~/.local/bin/ham`.
- `--endpoint URL` sets the stage URL.
- `--profile NAME` sets the AWS profile for `ham`.
  Static keys, `credential_process`, SSO, and assume-role profiles work.
  SSO and assume-role profiles need AWS CLI version 2.9.0 or later.
- `--region NAME` sets the region, such as `us-east-1`.
- `--default-repo REPO` sets the repository the terminal app preselects.
  You use a CodeCommit repository whose name the stage's repository names cover. The default argument form is `cc:hamh-e2e-NAME`. A stage can allow other names.
- `--yes` or `-y` skips the questions and the confirmation.
- `--no-input` skips the questions and the confirmation.
  Use it with `--yes` or `--dry-run`.
- `--dry-run` shows the plan without changing anything.
- `--help` or `-h` shows help.

#### What setup.sh does

1. **Checks the machine.**
   macOS and Linux are the targets.
   The script refuses to run as root.
   It checks that `git` runs.
   Git is needed for:

   ```bash
   ham clone
   ```

   It checks AWS credential sources in this order:
   - The profile named with `--profile NAME`.
   - The profile in `awsProfile`, the ham config profile setting.
   - `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.
   - The profile named by `AWS_PROFILE`.
   - The default profile.

   The `--profile` option sets the profile in the ham config.
   For profiles, it reads only AWS section and key names.
   It reports `credential_process`, static keys, SSO, or a role.
   It reads no credential value.
   A failed profile check lists the profiles it found.
   It shows the option that picks each profile.
   SSO and assume-role profiles are accepted.
   For these profiles, setup checks the AWS CLI version.
   It uses `aws` on the PATH or the program `HAMH_AWS_CLI` names.
   The AWS CLI must be version 2.9.0 or later.
   A missing or older AWS CLI stops setup before anything is installed.
   Setup then gives the [AWS CLI install page](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html).
   For an SSO profile, setup prints `aws sso login --profile NAME`.
   Setup asks the AWS CLI only for its version.
   Setup never writes to your AWS files.
   An unreadable ham config file is reported as such.
   An endpoint given or stored means `ham doctor` will run.
   That requires a Region before setup installs anything.
   Setup checks `--region`, the ham config, `AWS_REGION`, then the AWS profile.
   Without a Region, setup stops before installing.
   Missing `unzip` causes a warning.
   You need `unzip` only to open a zip by hand.
   Failed checks list every problem and leave everything unchanged.

2. **Asks for what you left out.**
   On a terminal, setup asks at most six questions, one after another.
   Each title reads `Question N: ...`, where N counts the questions this run asks, in order.
   A question whose option you gave is not asked and takes no number.
   Setup shows no total.

   The questions come in this order:

   - **What to set up.** Full setup, the default, or client-only setup. `--full`, `--client-only`, and any option that implies a mode skip it.
   - **Stage endpoint (`--endpoint`).** The client-only setup only.
   - **Where `ham` comes from (`--from`, `--build`).** The client-only setup only. It appears when setup finds no `ham` at `PREFIX/bin/ham` or on PATH and you give none of `--from`, `--sha256` or `--build`. You can choose to build from this checkout, to supply a directory that holds `ham` and `SHA256SUMS`, or to stop. The build choice appears only when `Cargo.toml` and `crates/ham` are present and `cargo` is on PATH.
   - **AWS profile (`--profile`).** Both setups.
   - **Region (`--region`).** Both setups.
   - **Where to build (`--build-on`).** The full setup only. It appears only when your machine has `cargo`, `cargo-zigbuild`, `zig`, `node` and `docker` on PATH. Choice 1 is the runner in your AWS account, the default. Choice 2 is your machine.
   - **Default repository (`--default-repo`).** Optional, and the client-only setup only. It appears only when an endpoint is known: typed, answered above, or stored in the ham config. Press Enter to skip it. Runs then return a zip.

   Press Enter to take the answer shown in brackets.
   Type `q` or press Ctrl-D to stop with nothing changed.
   Your answers fill the same settings as the options.
   Nothing is written before you confirm the plan.
   `--yes`, `--no-input`, and a missing terminal ask no questions.
   On a terminal, `--dry-run` asks the due questions.
   `--dry-run` writes nothing.

   The endpoint question asks for the stage endpoint, matching `--endpoint`.
   It applies to the client-only setup only.
   You can give its URL.
   The URL must use `https`.
   It should end with `/direct`.
   A URL without `/direct` is accepted with a warning.
   Every call to that URL then returns HTTP 403.
   With no stored endpoint, the question is a menu.
   After you choose client only at the first question, or when `--from` or `--build` implies client only, the menu offers three choices: you have its URL; deploy a stage into your own AWS account, which switches to the full setup; or `not now`, the default.
   If you typed `--client-only`, the menu offers two choices: you have its URL, or `not now`, the default.
   The deploy choice is absent then, because `--client-only` promises that nothing is created in your AWS account.
   `not now` writes no endpoint and skips `ham doctor`.
   Setup then names two routes to an endpoint.
   With a stored endpoint, Enter keeps it.
   You can type another endpoint.

   The source question appears on a terminal for the client-only setup, when no `ham` is installed and you gave none of `--from`, `--sha256` or `--build`.
   Its prompt is `Source [1]: `, and Enter takes choice 1.
   The build choice compiles `ham` from this checkout when `Cargo.toml` and `crates/ham` are present and `cargo` is on PATH.
   The directory choice asks `Directory with ham and SHA256SUMS: ` for a directory that holds your built client.
   The stop choice prints `there is no ham binary to install` with the ways to get a client, and exits with code 1 and nothing changed.
   A person who answers "deploy one for me" at the endpoint question gets the full setup, which builds the client in the account, and is not asked this question.
   With `--endpoint` given, the source question is the first question of the run.
   With `--yes`, `--no-input` or no terminal, setup asks no source question and stops with exit code 1 and the message `there is no ham binary to install`.

   The profile question asks for the AWS profile, matching `--profile`.
   Its numbered menu reads `~/.aws/config` and `~/.aws/credentials`.
   Each row shows the profile's kind.
   Kinds include `credential_process`, static keys, SSO, and assuming a role.
   Row 0 offers AWS variables only when both keys are set.
   Those keys are `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.
   The default comes from the ham config first.
   Next come the AWS keys, then `AWS_PROFILE`.
   Next comes the profile named `default`, then the only usable profile.
   Every kind of profile in the menu is usable.
   SSO and assume-role rows say AWS CLI version 2.9.0 or later is needed.
   Choosing either kind is accepted like any other profile.
   For SSO, setup prints `aws sso login --profile NAME`.
   Setup never edits your AWS files.
   Press `r` to read the files again after adding a profile.

   The Region question asks for the Region, matching `--region`.
   Its default comes from the ham config first.
   Next comes the Region in the endpoint's host name.
   Next come `AWS_REGION` and the chosen profile's region line.
   A Region differing from the endpoint's host Region gets a warning.
   Setup then asks `Keep ... anyway? [y/N]`.

   The default repository question asks for an optional default repository, matching `--default-repo`.
   It applies to the client-only setup only.
   This is a CodeCommit repository that ham preselects.
   Setup asks this question only when an endpoint is known.
   Press Enter to skip it.
   Without a default repository, runs return a zip.
   Setup never asks for a key, secret, or token.

3. **Shows the plan and asks for permission.**
   The question is `Go ahead? [y/N]`.
   `--yes` and `--dry-run` skip that question.
   `--no-input` also skips that question.
   `--no-input` needs `--yes` or `--dry-run`.
   Without either, the client-only setup exits 2.
   Without a terminal, setup needs `--yes` or `--dry-run`.
   Otherwise, it stops and tells you to add either option.
   After you answer a question, the plan ends with an `again:` line.
   That line gives a command repeating your answers as options.
   It includes `--yes`, so another run asks nothing.
   For `--build`, the plan says a first build takes about 11 minutes.
   It needs 3 GB of disk.
   It also needs `rustup`.

4. **Installs the binary to `PREFIX/bin/ham`.**
   The checksum is checked.
   Setup creates the relative link `cah` to `ham` beside the installed binary.
   If `PREFIX/bin` is missing from PATH, it prints:

   ```bash
   export PATH=...
   ```

   It never edits your shell startup file.

5. **Checks that the binary runs offline.**
   It runs:

   ```bash
   ham models
   ```

   It also prints the installed version with `ham --version`.

6. **Writes config values from your options.**
   It writes values from your options and your answers.
   It uses:

   ```bash
   ham config set
   ```

   The endpoint goes into `api_endpoint`, the endpoint setting.
   The AWS profile goes into `aws_profile`, the profile setting.
   The Region goes into `region`, the Region setting.
   The default repository goes into `default_repo`, the default repository setting.
   This keeps the config file valid.
   It never invents an endpoint.
   Without config options or answers, it leaves the config file untouched.

7. **Initializes the rules.**
   It runs:

   ```bash
   ham rules init
   ```

   It replaces only default or pack files holding earlier text.
   Those files must also be unedited.
   A file you edited is kept.

8. **Runs doctor when an endpoint is set.**
   It runs:

   ```bash
   ham doctor
   ```

   The client-only setup makes no AWS call of its own.
   `ham doctor` is its one network check.
   The catalog check states how old the newest model smoke record is and passes whatever its age.
   Setup runs doctor without an age limit, so a current ham shows no `WARN catalog` line.
   A `FAIL catalog` line means no model is selectable.
   Setup then exits 3.
   A `WARN versions` line means ham and the stage backend report different versions.
   That line is advice and does not stop the run.
   After doctor, setup repeats which account ham signs as.
   That must be the account that hosts the stage.
   A `FAIL identity` line gets an account hint.
   The stage accepts callers from its own AWS account only.
   Your profile must belong to that account.
   Without an endpoint, setup skips doctor.
   It names two routes to an endpoint.
   To get an endpoint, ask the person who runs the stage or run the full setup.
   Setup also prints what to run next.

9. **Prints the next steps.**

The script writes no secret.
It deletes nothing.

### Without setup.sh

You can do each step by hand.
Use the commands in "Your first run" below.

The credentials requirement matches "Before you start": a static-key, `credential_process`, SSO or assume-role profile, or `AWS_*` variables.

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Done. |
| 1 | A prerequisite or step failed. |
| 2 | Bad usage. |
| 3 | Installed, but `ham doctor` found a problem. |
| 4 | You cancelled, or a required confirmation is missing. Examples: full setup with `--yes` without `--acknowledge-costs`, full setup with `--no-input` without `--yes`, or a teardown with `--yes --acknowledge-teardown` and no `--account-id`. |
| 5 | Bootstrap, deploy, or initialization failed. After `The stage is unchanged.`, the deploy refused for a reason that waiting does not cure. |
| 6 | An operation is running and is safe to resume. Run `setup.sh` again to attach. `--status` also returns this code while a build is running or the stage is being changed. |
| 7 | A conflicting operation, source mismatch, or configuration mismatch. Examples include a dirty clone, a different account from `--account-id`, a running build with other inputs, active runs blocking an update, a deploy lock that another setup holds, a commit older than the stage's, a stage commit that your clone does not hold and whose VERSION is not lower than yours, another operator without `--change-operator`, another operation changing the stage, or a result or endpoint mismatch. A result mismatch installs nothing. |
| 8 | Cleanup is incomplete. A stack, a retained resource, the runner, another resource of the stage, a failed step or a failed read remains. |
| 9 | Teardown removed everything except the network resources that an AgentCore-managed network interface holds. Run it again after AWS releases the interface, or add `--network-wait-minutes full`. |

### Moving from the earlier command name

You need this section if you use the alias `cah` or find the earlier names in your files or AWS account. Your files stay intact, and the earlier names keep working until the end versions listed below.

**The command**

- `setup.sh` installs `ham` and a relative symbolic link named `cah` that points to `ham`. Both live in `~/.local/bin`, or in `DIR/bin` with `--prefix DIR`.
- The alias `cah` prints one notice on standard error. Standard output matches `ham`. The exit code also matches.
- Building the client yourself or copying a binary by hand makes no alias. You can create one in the install folder with `ln -s ham cah`.
- Setup replaces an existing `cah` only if it is a link to `ham` or a recognised program from the earlier release. Recognition uses a SHA-256 hash in a setup receipt or the text `x-cah-backend-version` in the file. Setup keeps any other file named `cah` and prints a warning.
- `./setup.sh --client-only --from <dir>` exits 1 before changing anything if the directory holds only a `cah` program.
- The message box accepts `cah` as a command word alongside `ham`.
- A line starting with `ham` and an unknown lower-case word is refused with the closest command names. The hint is `To send it as chat, use /send <text>`.
- Pull request titles and message prefixes read `ham: ` even when you start the program with the alias `cah`.

**The notice and the switch**

- Compatibility notices are on by default. You can silence all of them with `HAMH_NO_DEPRECATION_NOTICES=1` or `ham config set ui.deprecation_notices off`.
- The setting `ui.deprecation_notices` is a true-or-false key in the `[ui]` table of `config.toml`. The environment variable forces notices off whatever the file says. The switch takes effect at the next start of `ham`.

**Settings and rules folder**

- `~/.config/ham` counts as populated only when it contains `config.toml`, `engines/`, `rules/`, `skills/`, `continue.md` or `review.md`. An empty folder does not count.
- If only `~/.config/cah` holds content, `ham` reads it read-only and prints one notice. A command that needs to write exits 2 and tells you to run `ham config migrate`. Nothing writes the earlier folder.
- If both folders hold content, `~/.config/ham` wins. `ham config show` says the earlier folder is not read.
- You can preview the copy, then copy your settings and rules.

```bash
ham config migrate --dry-run
ham config migrate
```

- Migration copies the listed content byte for byte and keeps file modes. It uses a temporary sibling folder and renames it into place to avoid a partial destination. It refuses symbolic links and exits 2 if a different file already exists at the destination.
- The earlier folder stays untouched. You can delete it when you no longer need it. Migration honours `XDG_CONFIG_HOME` for both folder names.
- `setup.sh` runs migration in its Config step when only the earlier folder exists. A plain `ham` never migrates by itself. Migration never copies `setup/`, the folder of the setup receipts.

**Environment variables**

- Each documented variable that starts with `CAH_` is read when the variable with the same name and the prefix `HAMH_` is unset. You see one notice per variable name per process on standard error before the terminal screen opens. The `HAMH_` value wins when both spellings are set, except for conflicting selectors.
- The selectors are `CAH_AWS_PROFILE`, `CAH_ACCOUNTS_FILE` and `CAH_OWNER`, with current names `HAMH_AWS_PROFILE`, `HAMH_ACCOUNTS_FILE` and `HAMH_OWNER`. Different values for both spellings of a selector make the command exit 2. A selector is never ignored and never falls through to the default account.
- Other test and development variable names carry only the new prefix. Commands you run never fail because of those names.
- Accounts-file readers accept both `CAH_AWS_PROFILE` and `HAMH_AWS_PROFILE` as the selector word. New accounts files carry `HAMH_AWS_PROFILE`.
- You can replace the `CAH_` spellings in your environment with their `HAMH_` spellings.

**Records folder in your repositories**

- A run chooses one records folder per repository once per run. If exactly one of `.ham/` and `.cah/` holds state, it uses that folder. If neither holds state, it uses `.ham/`.
- If both folders hold state, the run refuses to start or continue and names both. An empty `.ham/` never hides a populated `.cah/`.
- The first line of the prompt names the chosen folder. Every tool that writes records receives that folder. `.cah/test-command` is read when `.ham/test-command` is absent.
- A session sets both `HAMH_` and `CAH_` spellings of `CONTEXT_DIR`, `ATTACHMENTS_DIR`, `RESEARCH_URL`, `RESEARCH_WAIT_S` and `TOOLS_URL`. The session image keeps `cah-research` and `cah-services` as links to `ham-research` and `ham-services`. Your rules and skills that use those earlier names keep working.
- Stored-record readers accept earlier keys such as `cahSha256` and schema ids such as `cah-research-item/1`. New records carry the new names.

**Repositories and pull requests**

- You type the repository name for `--new-repo`. The client generates no repository name. A stage deployed under the current names accepts `hamh-e2e-new-<yyyymmdd>`. A stage deployed under the earlier names accepts `cah-e2e-new-<yyyymmdd>`. The stage refuses names outside its forms; a stage that has the check of a start (issue 1201) refuses such a name at the start, before any run exists, and `--check` on the start line shows the refusal without starting anything.
- For a stage that sends only `x-cah-backend-version`, the `versions` line of `ham doctor` shows a WARN. The warning says the stage is deployed under the earlier names. It says the stage still works with this `ham`. It advises that `--new-repo` takes names starting with `cah-e2e-new-`. A stage that sends the current header gets no such advice. The advice ends with version 6.00. After 6.00, you type an explicit `cah-e2e-new-<yyyymmdd>` name for `--new-repo` against a stage deployed under the earlier names.
- Existing repositories with the prefix `cah-e2e-` remain accepted as pull request targets by the delivery check, IAM patterns and teardown. Each applies its own ownership check. Teardown keeps `cah-e2e-*` repositories.
- A repository rule that lists the default entry `hamh-e2e-*` also covers names that start with `cah-e2e-`; a rule without that entry covers exactly its entries. The new stage has its own allowlist, so each earlier repository still needs `ham-admin repos allow cc:<name>`.

**A stage deployed under the earlier names**

- A stage uses the earlier names when its name prefix and project tag both belong to that generation. `./setup.sh --status` reports `state=legacy`, or `state=legacy-retained` when only a retained VPC or bucket remains. `./setup.sh --doctor` fails with the same sentence.
- `./setup.sh --update` and `./setup.sh --full` exit 7 before creating anything. The earlier stage keeps running. `ham` still talks to it, so `ham pull` works against its endpoint.
- No data moves to a new stage. A new stage starts empty.

To replace the stage, follow these steps:

1. You install the client against the endpoint with `./setup.sh --client-only --endpoint <old endpoint URL>`; on a machine without `ham`, you supply `--build` or `--from <directory>` or answer the prompt asking where `ham` comes from. You read the endpoint URL from the output `V1ApiUrl` of the CloudFormation stack `cah-direct-control` when you do not have it.
2. You run `ham pull <runId>` for each run you want to keep.
3. You run `./setup.sh --teardown`. It makes one plan for both generations by default. `--only legacy` or `--only current` limits the plan to that generation.
4. You run `./setup.sh --full`.

**When the earlier names stop working**

- Version 6.00 ends the alias `cah`, the environment-variable fallback, the config-folder fallback, the earlier backend-version header and the accounts-file selector word `CAH_AWS_PROFILE`.
- Version 6.00 also ends support for the records folder `.cah/`, the earlier session helper commands and variables, repository names starting with `cah-e2e-`, earlier stored-record keys and schema ids, and teardown of a stage deployed under the earlier names.

After 6.00, the alias `cah` is gone without a message. The `CAH_` variable fallback ends without a message. The `~/.config/cah` fallback ends without a message. You copy settings from `~/.config/cah` with `ham config migrate` before 6.00. The fallback for the earlier header `x-cah-backend-version` ends without a message. The advice from `ham doctor` about repository names is gone.

After 6.00, the held-data fallbacks end. These fallbacks cover the records folder `.cah/`, session helper links and variables, repository names starting with `cah-e2e-`, earlier stored-record keys, and earlier schema ids. For held data that needs these fallbacks, `ham` refuses with a message that names the old folder, link or variable. Teardown of a stage deployed under the earlier names ends. Detection of a stage deployed under the earlier names never ends.

## What a run does, in plain words

1. `ham` sends your prompt, rules, and model name in one signed call.
2. The service checks the request before writing anything. It refuses an empty request, a request that is too large to send (see "Limits" at the end of this guide), unlisted models and invalid rules. The prompt itself has no size limit of its own.
3. A workflow prepares the base by copying your repository into S3. For `--s3-only`, it puts an empty base in S3.
4. One session of the engine of the run starts in an isolated AgentCore microVM, a virtual machine. The session uses short-lived credentials. Your prompt reaches the engine word for word, after one short block of the harness on how the run delivers. The engine works until it stops. If the model provider fails meanwhile, the session resumes the engine and may switch to another model; see "When the model provider fails".
5. While Cline works, the service saves a copy of the work (a snapshot) to S3 when files changed: every 15 seconds by default. A copy after a tool call comes no sooner than 15 seconds after the last one. A session's first copy can come at the end of its first tool call; after it, under the default timer, the copies keep the 15-second timer, and a tool call brings the next copy forward only when you lengthened the timer. A commit that changes no file is saved by the next look too. When Cline stops, the session commits what the files hold. It compares the files with that commit by content, so an edit that git does not show (one that kept the file's size and time) is committed too, in a commit of its own that names the files. It saves that end state as the latest snapshot. It then uploads the full git history.
6. The service checks the bundle for secrets, protected paths, and size limits. It opens a CodeCommit pull request when a repository is targeted. It builds the zip and records the outcome label.
7. `ham` shows progress and downloads the zip. It prints a card with the links.

The whole path has 29 workflow states; you do not need them to use `ham`.

The zip contains the code the engine left. It includes the full git history in `repo.bundle`.

The product does not run or judge the work.
It records how the engine stopped.

The label says "Cline reported done" or "OpenCode reported done" only when that engine says so.
Otherwise, it says "<Engine> stopped: <reason>", using the engine's name.

### What your repository's commands see in the session

Every command the engine runs in the session, a test of your repository included, gets these AWS variables:

| Variable | What it holds |
| --- | --- |
| `AWS_CONFIG_FILE` | The session's own AWS config file. It holds one profile, `agent`, whose `credential_process` asks the worker for short-lived credentials. |
| `AWS_SHARED_CREDENTIALS_FILE` | A path where no file exists, so no shared credentials file is read. |
| `AWS_PROFILE` | `agent` |
| `AWS_REGION` | The stage's Region. |
| `AWS_DEFAULT_REGION` | The stage's Region. |
| `AWS_EC2_METADATA_DISABLED` | `true` |
| `AWS_SDK_LOAD_CONFIG` | `1` |

The session removes `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN` and `AWS_BEARER_TOKEN_BEDROCK`, so no key reaches a command.
Cline and OpenCode get the same variables.
A test that expects no AWS profile, or that fails on a profile it does not know, can run as `env -u AWS_PROFILE <command>`.
The clean-checkout test report gives its commands fewer variables: see "The test report".
The session sets no time zone, so `date` prints UTC.
A rule of yours that wants dates in your time zone names the zone, for example `Write dates in America/Denver.`: the default rules' stamp on a rule uses a zone your rules name.

### Does a run use several agents?

The harness uses one Cline session and starts no other agent.
The harness has no planner and no roles.
A run on OpenCode is the same: one session, and OpenCode starts its helper agents itself with its `subagent` tool.

Cline's `spawn_agent` tool starts a sub-agent: a helper that Cline starts itself.
The harness leaves `spawn_agent` on by default.
You can switch it off for your runs with `tools.disable` in the engine file; see [Engine settings](#engine-settings).
The harness has no tool to start, steer or stop sub-agents.
Cline chooses whether to use sub-agents, and its choice differs by task.

A run waits for its sub-agents, and the wait has limits. Cline cannot go on with the step that started them until they return, and no file changes in the meantime. The harness cancels
the wait when no sub-agent has returned a result for 25 minutes, or when the oldest open sub-agent has run for 75 minutes. A sub-agent that starts further sub-agents does not restart the
25 minutes; only a result that comes back does. Cline has no way to cancel one sub-agent, so the harness cancels the whole prompt, and every sub-agent that is still running ends. It then
tells Cline, in the same session, that its sub-agents did not return, that their findings are missing and that it should finish with its own tools and not start sub-agents again. The run
goes on and can still end with Cline's own final message. The run's events show one `goal-loop` line that names the limit that was reached. The harness does this at most twice in a run.
A third wait that reaches a limit ends the run like the other stalls of the goal loop do. The two hour limit with no changed file stays the last limit. The person who runs the stage
changes the two limits with `AGENTD_GOAL_HELPER_SILENCE_S` and `AGENTD_GOAL_HELPER_WAIT_S`; `0` switches one off. The limits apply while the goal loop runs. With `--goal off` or
`AGENTD_GOAL=off`, a run has no such limit.

### Tools the harness gives Cline

The tool layer is off by default on a stage.

Cline, the coding agent, does the work of a run. Besides its own tools, it can call tools that the harness provides. A small tool server offers them. The server runs inside the run's microVM, the run's own small virtual machine. agentd, the program that supervises Cline there, starts it.

The server speaks MCP, the protocol Cline uses to call such tools. It listens on `127.0.0.1` inside the microVM. That is the loopback address: nothing outside the microVM can reach it. It uses port `3130`, or another free port that Cline may connect to when `3130` is taken.

The server offers one tool: `code_search`. Cline shows it as `ham__code_search`. That is the server name `ham`, two underscores and the tool name. The stored events of a run use the joined name. The run summary uses the bare name `code_search`. OpenCode shows the same tool as `ham_code_search`; the tool is the same for both engines.

Cline's own search tool, `search_codebase`, stays on. Cline decides which tool to use.

#### Who switches it

- The layer is off by default on a stage. A stage is one deployed copy of the harness in an AWS account.
- The person who runs the stage turns it on or off at deploy time with `HAMH_TOOLS_MODE`. The values are `on` and `off`.
- A change reaches new runs only. A run that is already running keeps the setting it started with.
- `ham` has no config key, flag or command for the tool layer. Cline reads the tool settings itself at the start of each session.
- You cannot switch the layer off for one run. The engine setting `tools.disable` takes only `spawn_agent` and `fetch_web_content`, so it does not touch `ham__code_search`. See [Engine settings](#engine-settings).
- With the layer off, no server starts and the run summary has no `tools` block.
- If the server cannot start, the run goes on without the tools and the block says why. The tool server never ends a run.

#### How to tell whether a run used it

A run that had the layer on has a `tools` block in its run summary. agentd writes the summary file `summary.json` when the run ends. The delivery step copies the summary into `evidence/direct.json`. The block is the member `summary.tools` of that file.

To read it, pull the zip with `ham pull <runId>` and unzip it. Or pull only the evidence zip with `ham pull <runId> --artifact evidence`. The zip holds one top folder, `<repo>-<runId>-<sha7>/` (`<repo>-<runId>-<sha7>-evidence/` in the evidence zip). The file `evidence/direct.json` sits inside it. After unzipping, change into that folder. There, `jq .summary.tools evidence/direct.json` prints the block.

A run without the block was started while the layer was off, or on a stage built before the layer existed. The block holds words and counts only. It never holds a search pattern, a path or a result.

| Member | Meaning |
| --- | --- |
| `enabled` | `true` when the server started and its tool list was registered. `false` when it did not start. |
| `port` | The loopback port the server bound. |
| `connect` | What the harness saw of Cline's connection. Left out when no session was judged. |
| `list` | The bare names of the tools the server offers. At most 16. Today `["code_search"]`. |
| `counts` | Left out when `enabled` is `false`. |
| `counts.calls` | Calls per tool, including calls that failed or were refused. |
| `counts.failed` | Calls that ran and failed: `error: unavailable`, `error: timeout` or an internal fault. |
| `counts.refused` | Calls the server did not run: `error: usage`, `error: busy` or `error: refused`. |
| `counts.truncated` | Calls whose answer was cut short. |
| `counts.restarts` | How often the server task ended and started again on the same port. At most 3. |
| `counts.p50Ms` | The median time of the calls that ran, in milliseconds. Left out when no call ran. |
| `counts.p95Ms` | The 95th-percentile time of the calls that ran, in milliseconds. Left out when no call ran. |

Cline connects to the server once per session. Thirty seconds after the first prompt of a session, the harness checks what the server saw. `connect` holds one of three words:

| Word | Meaning |
| --- | --- |
| `none` | Nothing arrived from Cline. |
| `handshake-only` | Cline said hello (`initialize`) and never asked for the tool list. |
| `ok` | Cline asked for the tool list. |

When a run has several sessions, `connect` shows the worst word of the sessions that were judged. A session that ends before its 30 seconds are over is judged only if the tool list had already arrived.

Cline skips a tool server it cannot read, and it does not say so. A block with `enabled` `true` and `connect` `none` or `handshake-only` therefore means the server ran and Cline did not use it. Use `counts.calls` to see how many calls Cline made.

This example comes from the fixture of the protocol tests. Its numbers are not from a run.

```json
{"enabled": true, "port": 3130, "connect": "ok", "list": ["code_search"], "counts": {"calls": {"code_search": 3}, "failed": 0, "refused": 1, "truncated": 1, "restarts": 0, "p50Ms": 181, "p95Ms": 318}}
```

#### What `ham__code_search` accepts

Cline calls the tool with a JSON object. The server refuses a member that is not in this table. It also takes the snake_case spelling of a member, so `max_results` is read as `maxResults` and gets the same checks. The spellings are `max_results`, `max_per_file`, `files_only`, `include_hidden` and `include_ignored`. The tool list Cline is shown still names only the camelCase names. Sending both spellings of one member in one call is refused. A work tree is the run's repository. A glob is a file-name pattern such as `*.rs`.

| Argument | Type | Allowed values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `pattern` | text | Required. 1 to 1,000 characters, one line, no NUL byte. | none | A regular expression (Rust syntax), or a literal when `fixed` is `true`. |
| `fixed` | true or false | | `false` | Treat `pattern` as literal text. |
| `paths` | list of text | At most 10 entries, each 1 to 1,024 bytes. | the whole work tree | Files or directories to search. |
| `glob` | list of text | At most 10 entries, each 1 to 1,024 bytes. | none | Include globs. A leading `!` excludes. |
| `maxResults` | whole number | 1 to 200 | `50` | Stop after this many matches. |
| `maxPerFile` | whole number | 1 to 50 | `10` | At most this many matches per file. |
| `filesOnly` | true or false | | `false` | Return only the names of files that match. |
| `count` | true or false | | `false` | Return match counts per file. `filesOnly` and `count` together are refused. |
| `context` | whole number | 0 to 5 | `0` | Lines of context around each match. |
| `includeHidden` | true or false | | `false` | Also search hidden files and directories. |
| `includeIgnored` | true or false | | `false` | Also search files that `.gitignore` excludes. |

- The search is case sensitive. A search of the whole work tree leaves out the `.git` folder. A `paths` entry inside `.git`, or a `glob` entry that matches it (`.git`, `*` or `**`), searches it. Files larger than 2,097,152 bytes (`--max-filesize=2M`) are skipped. Links are not followed.
- A relative entry in `paths` is read against the work tree. An absolute entry must lie inside the work tree or inside the run's context folder. The context folder sits outside the repository and holds the files that research places. An entry that leaves them, through `..` or a link, is refused. An entry that does not exist ends in `error: usage`.
- That check is the tool's own rule. It is a second line of defence and no security boundary: Cline's shell runs as the same user and can read the same files.
- The tool runs ripgrep, a fast text search program, as the same user as Cline. Its environment holds no AWS variables.
- Results come in path order, so the same call returns the same first matches.

#### What `ham__code_search` returns

| Answer | Shape |
| --- | --- |
| Matches | One `path:line:text` line per match. Lines of a file come in line order. |
| Matches with `context` above 0 | Context lines read `path-line-text`. A line with `--` separates the groups. |
| `filesOnly` | One file name per line. |
| `count` | One `path:number` line per file. A last line `total: <N> matching lines in <M> files` follows when `maxResults` or the size limit did not cut the answer short. A cut-short answer ends with a `[stopped at ...]` note and has no total. |
| Nothing found | `no matches` |

Paths in the work tree are relative to it. Paths in the context folder are absolute. A line of text over 300 characters is cut to 300 characters, counting the `…` marks. The cut keeps the first match in view and shows `…` at each end that was cut. Control characters other than tab show as the replacement character.

The text of an answer is held to 7,000 characters. The whole result, with its wrapping, is held to 7,500. Cline cuts a result at 8,000 characters, so the tool stays under that.

When an answer is short on purpose, its last lines are notes. A note starts with `[` and names the reason:

| Note | Meaning |
| --- | --- |
| `[stopped at 50 matches (maxResults); narrow the pattern, paths or glob, or raise maxResults]` | The call reached `maxResults`. The number is the value of the call. |
| `[maxPerFile 10 reached in 2 files; raise maxPerFile or narrow paths]` | Some files had more matches than `maxPerFile`. |
| `[stopped at the size limit of one answer after N matches; narrow the pattern, paths or glob]` | The answer reached its size limit. |
| `[N line(s) too long to show was/were skipped]` | The search skipped lines that were too long to read. |
| `[search incomplete: some results may be missing]` | The search could not read every file. |
| `[shortened: showing N of M characters]` | The server cut the text to fit the 7,500 characters. |

A failed call starts with `error:` and one of five words. The result is marked as an error. Cline still passes it to the model as a finished call, so the model reads the text.

| Word | Meaning |
| --- | --- |
| `usage` | The arguments are wrong. The text names the member at fault and the rule, and never repeats a value: `unknown member query (allowed: pattern, fixed, ...)`, `maxResults: must be a whole number from 1 to 200`, or `maxResults and max_results are one member; send one of them`. An unknown member is named only when its name is 1 to 40 letters, digits and `_`; any other name reads `a member whose name is not shown`. A pattern or glob that ripgrep does not accept also ends here. The text advises to check the expression and the glob, and to set `fixed` to search for literal text. An entry of `paths` that does not exist ends here too. |
| `busy` | Four searches already run, or the server already holds eight calls. Retry shortly. |
| `refused` | A path lies outside the work tree and the context folder, or it exists and cannot be opened. |
| `timeout` | A search ran longer than 10 seconds. The server stops it. Narrow the paths or the pattern. |
| `unavailable` | ripgrep could not start or failed, the work tree is not available, or the search output could not be read. |

A `usage` refusal is the server's own check of the arguments. ripgrep never starts, so the call ends in about a millisecond. The worker log names the word for every call, in the line `direct tools call tool=code_search result=usage ms=<n> bytes=<n>`. The run summary counts these calls under `counts.refused`, together with `busy` and `refused`.

Two earlier runs refused one search each in 1 ms. Their arguments are no longer stored, so the cause is inferred, not seen. A test sent the server the shapes a model is likely to write. Each of these was refused with `usage` in under a millisecond: a snake_case name (`max_results`, `max_per_file`, `files_only`), `path` as one string, `paths` as one string, `maxResults` as the string `"20"`, and an extra `query` or `regex`, with or without `pattern`. At that time the text did not name the member, and its list of allowed members was cut short. The snake_case names are now accepted. The other shapes are still refused, and the text names the member to fix. A `paths` entry outside the work tree (`refused`) or one that does not exist (`usage`) also ends before ripgrep starts, in under a millisecond, so a path is an equally possible cause.

#### What it cannot do

- It does not search the web or the network. It runs no code and changes no file.
- It searches only the work tree and the context folder.
- It does not match across lines. A pattern is one line.
- It skips files larger than 2,097,152 bytes, and a call cannot raise that limit. It skips hidden and git-ignored files unless the call sets `includeHidden` or `includeIgnored`.
- Four searches run at once, and a search stops after 10 seconds. The server accepts a request body of at most 64 KiB and runs at most 8 calls at once.

## Your first run

If `setup.sh` already did some of these steps, skip them.

Set the endpoint URL supplied by your operator.

```bash
ham config set api_endpoint https://abc123xyz.execute-api.us-east-1.amazonaws.com/direct
```

Set the stage's Region.

```bash
ham config set region us-east-1
```

Set the profile that supplies your credentials.

```bash
ham config set aws_profile my-profile
```

The config file is `~/.config/ham/config.toml`. With `$XDG_CONFIG_HOME`, it is `$XDG_CONFIG_HOME/ham/config.toml`.

Print every config key.

```bash
ham config
```

The keys are `api_endpoint`, `region`, `aws_profile`, `default_repo`, `download_dir`, `default_model`, `input_wait_minutes`, `mouse`, `report_tests`, `run.goal`, `run.rules`, `run.skills`, `research.enabled`, `ui.notify`, `ui.bell`, `ui.mascot`, `run.report_command_minutes`, `run.stall_calls`, `run.stall_window_minutes`, `run.stall_min_calls`, `run.command_grace_minutes`, `run.final_message`, `run.lifecycle_flow`, `run.review_round`, `run.compute`, `run.stall_new_calls`, `run.cargo_no_debug_info`, `run.cargo_no_incremental`, `run.exclude_target_dir`, `run.outside_checkout_note`, `ui.deprecation_notices`, `ui.mascot_motion`, `run.max_run_hours`, `run.provider_sharing`, `default_backend`, `customer_content`, `ui.copy_limit_kib`, `run.max_interrupts`, `run.max_questions`, `run.max_fresh_sessions`, `research.max_file_mib`, `research.max_unpacked_mib`, `research.max_run_mib`, `run.container_signals`, `default_engine`, `update_source`, `run.copy_every_minutes`, `run.copy_every_seconds`, `run.delivery_note`, `run.recover_after_stop`, `ui.update_notice`, `run.remove_earlier_records`, `run.prompt_as_goal`, `run.prompt_help`, `run.memory_guard`, `run.memory_guard_floor_mib`, `run.memory_guard_every_ms`, `run.idle_timeout_retries`, `run.content_filter_switch`, `run.content_filter_lower_effort`, `run.content_filter_other_vendor`, `run.pr_into_base`, `run.wait_for_stage_update`, `run.keep_uploads`, `run.secret_repair`, `ui.signed_links`, `run.runway_ask_hours`, `run.same_ticket`, `run.watch_session`, `run.allowed_models`, `run.delivery_workflow_files`, `run.silence_minutes` and `engine.preview`.

Create your rules file and `continue.md`, the continuation file.

```bash
ham rules init
```

A file you edited is kept.
A default rules file or review file that you never edited is brought up to date when a new version of `ham` changes the default.

List the eight models offline; `*` marks the next-run model.

```bash
ham models
```

Check identity, api, versions, catalog, git-host, allowlist, model-quotas, the limits that can stop work (quota-use, session-limits, throttled-runs) and provider-data-sharing.

```bash
ham doctor
```

Each check prints one PASS, WARN or FAIL line. The exit code is 0 unless a check fails. A WARN line is advice. You see each repository allowlist entry indented on its own line directly under the `allowlist` line. With several backends, every line starts with the alias of its backend, and each backend's entries are listed under that backend's own `allowlist` line, so you see which account holds which repository. With `--json`, each entry of `allowlist` has a `backend` member with its alias (with one backend, entries have no such member). A backend whose allowlist cannot be read has its `FAIL allowlist` line and no entries; the other backends keep theirs. Each backend is checked at the same time as the others, with 20 seconds for all of its checks. A backend that cannot sign in names that one cause on each of its lines: its `identity` line names the profile and the cause, and its other lines say `not checked:` with the same cause. A backend whose endpoint does not answer is reported as `not reachable: <endpoint>: <reason>` on each line, without trying again, and its `identity` line says `not checked:` because no call reached it. The `versions` line of such a backend says that the version was not read and why. The `catalog` line states how old the newest model smoke record is and passes whatever its age. `ham doctor --catalog-max-age 24` prints `WARN catalog` when that record is more than 24 hours old; the value is a whole number of hours, 1 or more. The `git-host` line shows how each delivery target is reached: `cc:` (CodeCommit) uses the stage's role credentials and no git secret, and `gh:` (GitHub) and `gl:` (GitLab) are not supported. The `model-quotas` line shows the tokens-per-minute quota that the stage read for each model in its own AWS account, with the Service Quotas code, the account and the Region. It is a WARN that names each model whose quota is 0 (the stage refuses a run on it) and each model whose quota the stage could not read, with the reason; it is PASS when every quota was read and none is 0; it is a WARN with the error when the stage's model list cannot be read. It never fails and never changes the exit code. A stage that reads no quota (one older than this release) adds no such line. The `provider-data-sharing` line shows `run.provider_sharing` and the account's Bedrock data retention mode in the stage's Region; see "Models that need provider data sharing".

#### The limits that can stop work (issue 1283)

`ham doctor` names each limit that can stop a run, the use the stage measured against it, and where both numbers come from. The stage reads them in its own AWS account with its own role, at the time of the call, and keeps nothing. Each line is PASS or WARN, never FAIL, and never changes the exit code. A value the stage could not read is named "not read" with the reason, and nothing is refused for it.

| Line | What it shows | Where the numbers come from |
| --- | --- | --- |
| `quota-use` | Each model's tokens-per-minute quota, the use at the busiest minute of the last 15 minutes, and the share of the quota that use is (`used 1.5M tok/min at the busiest minute of the last 15 min, 75%`). The share is information, never a warning. WARN only for a use that was not read. | The quota: Service Quotas, service Amazon Bedrock, the code of the model's row, in the row's Region (the same read as `model-quotas`). The use: the CloudWatch metric `EstimatedTPMQuotaUsage` (namespace AWS/Bedrock, dimension `ModelId`, the model id), the Sum of each minute. Bedrock calls it an estimate: it counts what calls consumed, not what they reserved for their output, so calls can be throttled below 100 percent. |
| `session-limits` | The sessions the account allows at once (one run is one session, so this is the number of runs that can work at once), with the sessions in use (`3 of 5000`), and the rate of new runtime sessions (the runs that can start), with the period and unit the quota names (`new runtime sessions (runs that can start) per second: limit 25`). WARN when a value was not read. | The limits: Service Quotas, service `bedrock-agentcore`, codes `L-3E5722B2` (active session workloads) and `L-8EE2AEA2` (rate of new runtime session creation), in the stage's Region; the period is the one Service Quotas answers for the quota. The sessions in use: the CloudWatch metric `ActiveSessionCount` (namespace AWS/Bedrock-AgentCore, `Service` `AgentCore.Runtime`), the highest minute of the last 5 minutes. It counts every runtime session of the account in that Region, also those of other stages. |
| `throttled-runs` | Your active runs whose current session holds a throttled retry, each with the model it is on now, the number of throttled retries on that model and the session (`run 01M9... on Claude Opus 5.5 (...): 2 throttled retries in session 1`). WARN from the first such retry; PASS when there is none. | The run's own events: each retry the harness makes after a provider failure is a progress event, and a retry whose error names a throttle (`ThrottlingException`, "Too many requests", "Too many tokens", "Rate exceeded", the status 429 as a number of its own) counts. The retries are counted per model: after the harness switches the run to another model, the line names that model's own throttled retries, and nothing while it has none. A new session of the run starts the count again. |

The warning comes before throttling stops a run. The first throttled retry is the signal, and there is no other threshold: the harness then still has its retries, and its switches to other routes (see "When the model provider fails"). A run stops on a throttle only when they are spent. A stage older than this release adds none of these lines.

The terminal app shows the same warning in one row, also on an 80x24 terminal. On a run's screen, from the first throttled retry, the row under the header says `throttled, 1 retry on Claude Opus 5.5: the provider caps the rate; the run retries, and ham doctor names the limits`. On the Runs screen, the title row names your runs that a throttled retry holds back (`ham · Runs · throttled: 01M9HJ4M, 2 retries`; a wider terminal adds the model). The app reads the throttled runs alone (`GET /v1/limits` with the query `only=throttled`, which reads no quota of the account) beside its reads of the Runs list, at most once every 30 seconds.

Start a run without a repository.

```bash
ham "Add a function slugify(text) to a new module slugify.py with pytest tests" --s3-only --direct
```

Example output (the values are illustrative):

```text
started run 01JAB2CDEF3GH4JKMNPQRSTVWX
run 01JAB2CDEF3GH4JKMNPQRSTVWX active (green) agents 1 model Claude Sonnet 5.5
run 01JAB2CDEF3GH4JKMNPQRSTVWX active (delivering) agents 1 model Claude Sonnet 5.5
run 01JAB2CDEF3GH4JKMNPQRSTVWX complete (delivered) agents 1 model Claude Sonnet 5.5 outcome: Cline reported done
Run       01JAB2CDEF3GH4JKMNPQRSTVWX complete (delivered)
Outcome   Cline reported done
Model     Claude Sonnet 5.5 (global.anthropic.claude-sonnet-5-5)
PR        n/a
Zip       /Users/you/Downloads/s3-only-01JAB2CDEF3GH4JKMNPQRSTVWX-1a2b3c4.zip (sha256 9f8e7d6c5b4a, 48213 bytes)
Link      https://<presigned-url> (expires <time 15 minutes later>)
Clone     ham clone 01JAB2CDEF3GH4JKMNPQRSTVWX
Push      ham push 01JAB2CDEF3GH4JKMNPQRSTVWX <git-url>
Tokens    1200000  USD 1.54
```

- The first line appears on standard output. `ham` also prints the model line on stderr. For example: `model: Claude Sonnet 5.5 (global.anthropic.claude-sonnet-5-5), from built-in default`.
- On a terminal without `--json`, `ham` opens the full-screen dashboard. Lines appear with `--json` or when output is not a terminal.
- A direct run has no gates. Its status line shows no gate counts, and its card has no Evidence block.
- The card prints the outcome label on its Outcome line, and the model the run used on its Model line. The pull request description contains the label too. Inside the zip, `EVIDENCE.md` and `evidence/direct.json` contain it. The `run.completed` event also contains the label. See "Reading the outcome label".
- The card's Outcome line shows the label from `run.completed` (the harness's outcome event). The harness writes the zip announcement first. It writes `run.completed` right after that announcement. Once the run completes and announces its zip, `ham watch` keeps reading. It waits up to 30 seconds for `run.completed`. A cleared or aborted run skips this wait. If the event does not arrive, ham prints this on stderr: "ham: run.completed did not arrive within 30 s; the card has no outcome label". The Outcome line then reads "not received". The zip still downloads. The exit code still comes from the run status. `ham watch <runId>` shows the label once the harness writes it.
- A run that switched to another route or model can end on another model than the one you asked for. Then the card shows three lines. The Detail line starts "Ran on <model name> after <n> switches." It uses the model's display name. The cause follows as a sentence with a capital letter and full stop. The Model line shows the final model's name and id. The Requested line shows the requested model's name and id. The dashboard adds "Ran on <model name> after <n> switches" below Model. The line-mode status adds "ran on <model name> after <n> switches" after the model. Another route for the requested model has the same name. That route uses another inference profile. Its id appears beside the name. Runs without switches have no Requested line. Runs that switch back to their requested model have no Requested line. The `--json` output keeps the harness's detail text unchanged. This example requested Claude Sonnet 5.5 and ended on GLM 5.3. It switched 9 times.

  ```text
  Outcome   Cline stopped: the model provider failed
  Detail    Ran on GLM 5.3 after 9 switches. Engine error -32603: Internal error: The operation timed out.
  Model     GLM 5.3 (us.zai.glm-5.3)
  Requested Claude Sonnet 5.5 (global.anthropic.claude-sonnet-5-5)
  ```
- The pull request of such a run says it too. Its second line reads `Run <runId>. Chosen model <model id>. Ran on <model id> after <n> switches. Wall time <h m s>.`, and one switch reads `1 switch`. A run of more than one session ends the line with `Wall time <h m s> over <n> sessions (last session <h m s>).` A paragraph below it says which attempts ran on which model and the failure the last switch followed. When the description is too long and that paragraph is cut, a comment holds the whole paragraph, the whole failure of the last switch included. The records do not say which model changed which file.
- The zip goes into the download directory. `HAMH_DOWNLOAD_DIR` sets that directory first. Next comes `downloadDir` from the config, then the current directory.
- The exit code is 0 when the run status is complete. It remains 0 even if Cline stopped halfway, because the zip exists. Exit 0 does not mean "Cline reported done".

For a repository run, replace `--s3-only` with `--repo cc:hamh-e2e-<name>`. Add `--base <ref>` to start from another branch. You use `--new-repo cc:<name>` to create the repository first. You must use the name form `hamh-e2e-new-<yyyymmdd>`.

Start a run with this command form:

```bash
ham "<prompt>" ... --direct
```

Use `--prompt <text>` when the prompt starts with `-`, except a prompt that is only `-`: `--prompt -` reads the prompt from standard input, and a new run whose prompt is only `-` is refused with one sentence that names `--prompt -` and `--prompt-file`. Also use it when the prompt equals a subcommand name. `--direct` is required for the argv form.

A prompt longer than one command-line argument can be (Linux takes at most 131,072 bytes in one argument, and a longer one fails with "Argument list too long" before `ham` starts) comes from a file with `--prompt-file <path>`, or from standard input with `--prompt -`. Such a prompt is held to the limit of the request, 6,225,920 bytes as the request counts them (see "`--prompt-file <path>` and `--prompt -`: the prompt from a file or standard input" under "Options for one run").

These commands do not exist: `ham events`, `ham login`, `ham logs`, `ham run`, `ham show`, `ham start`, `ham status`, and `ham stop`. `ham` refuses each one alone and names the commands you likely want: `ham status` names `ham runs` and `ham watch`, `ham logs`, `ham show` and `ham events` name `ham watch`, `ham stop` names `ham cancel`, and `ham login` names `ham doctor` and `ham config`; `ham help <word>` and the app's suggestions name the same. None of these words is a command with a run id after it either, and neither is a word one edit away from a command (a letter added, dropped or changed, or two neighbours swapped): `ham status <runId>`, `ham show <runId>` and `ham pul <runId>` start nothing and name the unknown command, the closest commands, `ham watch <runId> --once --json` to read that run once, `ham runs --json` to list your runs and `ham watch <runId> --events` to read that run's events so far. To start a run with one of these words as the prompt, give it with `--prompt`, for example `ham --prompt status --s3-only --direct`. You can use `ham --help`, `ham -h` or `ham help` to print the usage screen. You can use `ham help <command>` or `ham <command> --help` to see a command's usage forms, explanation and options. You get exit code 0 for help or 2 for `ham help <word>` when the word is not a command. You can request help before any setup. `ham --version` and `ham -V` print the version of ham (see "The version tag").

### Start from a reviewed commit

Write `--base <branch>@<commit>` to pin the commit a run starts from (issue 1365). The commit is the full 40-character id that `git rev-parse <branch>` prints; upper case is read as lower case.

```bash
ham "<prompt>" --repo cc:hamh-e2e-<name> --base main@<40-character commit> --direct
```

- The stage reads the branch tip when the run starts and compares it with the commit before it writes the run's copy of the repository or starts a session. A tip that differs stops the run as blocked: no session starts and the engine makes no model call (the small model that names a run may already have named it), and the reason names the branch, the repository, the tip and the required commit, 12 characters each: `--base main@<commit>: the tip of main in cc:<name> is <tip>, not the required commit <commit>, so the run did not start; start it again with the commit the branch holds now, or move main back`.
- A held run (`--after`, `--start-at`, or a start the stage queued during its update) is checked when its session starts, not when you typed the line: a branch that moved in between stops it the same way.
- `ham` refuses a short commit (7 to 39 hex characters after the last `@`) before it sends anything and asks for the full commit. Any other text after an `@` is part of the branch name, as before.
- The pin takes `--repo cc:<name>` only. `ham` refuses it beside `--s3-only`, `--new-repo` and `--every`; a series starts each later run from the branch as it is then.
- With `--json` the start line names `baseRef` and `requiredBaseSha`. `ham runs --json` names `requiredBaseSha` beside `baseSha`, the commit the run started from.
- A stage of an older release does not know the pin. `ham` then says that the stage predates a pinned start commit and names `ham update`; it does not start the run without the pin.
- Files of `--attach` that do not fit in the request are uploaded into the run's own input when the start is accepted, before the stage compares the tip.

## Your settings

ham keeps your choices in a plain-text file.
The file uses TOML format.
You can edit the file by hand.
You can also use commands or the [Settings screen](#settings).

The client file is `~/.config/ham/config.toml`.
If `$XDG_CONFIG_HOME` is set and not empty, use `$XDG_CONFIG_HOME/ham/config.toml`.
The file holds no secret.
ham reads credentials from your AWS profile or `AWS_*` variables.
It reads those credentials when it signs a call.

Cline also has an engine file, `engines/cline.toml`, for the settings of the coding engine itself.
The section [Engine settings](#engine-settings) describes it.
The rest of this chapter is about the client file.

You need to change nothing to use the defaults.
With no file, a run sends the same request as before.
The file that `setup.sh` writes also leaves that request unchanged.

The file has 73 keys: `apiEndpoint`, `region`, `awsProfile`, `defaultRepo`, `downloadDir`, `defaultModel`, `inputWaitMinutes`, `mouse`, `reportTests`, `run.goal`, `run.rules`, `run.skills`, `research.enabled`, `ui.notify`, `ui.bell`, `ui.mascot`, `run.report_command_minutes`, `run.stall_calls`, `run.stall_window_minutes`, `run.stall_min_calls`, `run.command_grace_minutes`, `run.final_message`, `run.lifecycle_flow`, `run.review_round`, `run.compute`, `run.stall_new_calls`, `run.cargo_no_debug_info`, `run.cargo_no_incremental`, `run.exclude_target_dir`, `run.outside_checkout_note`, `ui.deprecation_notices`, `ui.mascot_motion`, `run.max_run_hours`, `run.provider_sharing`, `ui.copy_limit_kib`, `run.max_interrupts`, `run.max_questions`, `run.max_fresh_sessions`, `research.max_file_mib`, `research.max_unpacked_mib`, `research.max_run_mib`, `run.container_signals`, `run.copy_every_minutes`, `run.copy_every_seconds`, `run.delivery_note`, `run.recover_after_stop`, `ui.update_notice`, `run.remove_earlier_records`, `run.prompt_as_goal`, `run.prompt_help`, `run.memory_guard`, `run.memory_guard_floor_mib`, `run.memory_guard_every_ms`, `run.idle_timeout_retries`, `run.content_filter_switch`, `run.content_filter_lower_effort`, `run.content_filter_other_vendor`, `run.pr_into_base`, `run.wait_for_stage_update`, `run.keep_uploads`, `run.secret_repair`, `ui.signed_links`, `run.runway_ask_hours`, `run.same_ticket`, `run.watch_session`, `run.allowed_models`, `run.delivery_workflow_files`, `run.silence_minutes`, `engine.preview`, `defaultEngine`, `defaultBackend`, `customerContent` and `updateSource`.
The first nine and the last four are top-level keys in camelCase.
The sixty between them sit inside tables.
The `[run]` table holds `goal`, `rules`, `skills`, `report_command_minutes`, `stall_calls`, `stall_window_minutes`, `stall_min_calls`, `command_grace_minutes`, `final_message`, `lifecycle_flow`, `review_round`, `compute`, `stall_new_calls`, `cargo_no_debug_info`, `cargo_no_incremental`, `exclude_target_dir`, `outside_checkout_note`, `max_run_hours`, `provider_sharing`, `max_interrupts`, `max_questions`, `max_fresh_sessions`, `container_signals`, `copy_every_minutes`, `copy_every_seconds`, `delivery_note`, `recover_after_stop`, `remove_earlier_records`, `prompt_as_goal`, `prompt_help`, `memory_guard`, `memory_guard_floor_mib`, `memory_guard_every_ms`, `idle_timeout_retries`, `content_filter_switch`, `content_filter_lower_effort`, `content_filter_other_vendor`, `pr_into_base`, `wait_for_stage_update`, `keep_uploads`, `secret_repair`, `runway_ask_hours`, `same_ticket`, `watch_session`, `allowed_models`, `delivery_workflow_files` and `silence_minutes`.
The `[research]` table holds `enabled`, `max_file_mib`, `max_unpacked_mib` and `max_run_mib`.
The `[ui]` table holds `notify`, `bell`, `mascot`, `deprecation_notices`, `mascot_motion`, `copy_limit_kib`, `update_notice` and `signed_links`.
The `[engine]` table holds `preview`.
Commands name a key of a table with the table name and a dot, as in the list above.

ham writes `configVersion = 1` with the first table key.
You do not type that line.

The file must be UTF-8 text.
Its size must be at most 64 KiB.
It must contain no NUL byte.
It must contain no byte-order mark.

Here is a file after the goal loop is turned off in the Settings screen.
Your own comments stay where you put them.

```toml
# my ham settings
apiEndpoint = "https://abc123xyz.execute-api.us-east-1.amazonaws.com/direct"
region = "us-east-1"
awsProfile = "my-profile"
configVersion = 1

[run]
goal = false
```

### The config commands

Use these commands to read, change, or check your settings.

| Command | What it does |
| --- | --- |
| `ham config` | Prints every setting; `--json` prints JSON that includes the file path; with `[[backend]]` tables it then prints one `backend <alias>` line for each backend, and `--json` adds `backends` |
| `ham config get <key>` | Prints one setting; an unset key exits 1 with a note |
| `ham config set <key> <value>` | Writes one setting; either spelling of a key works, such as `default_model` or `defaultModel`; a switch takes `on`, `off`, `true` or `false` |
| `ham config unset <key>` | Removes the key so its default applies again |
| `ham config show [--json]` | Shows every key, its value in force, its origin and when a change takes effect; the origin is `flag`, `env` with the variable name, `file` or `default`; with `[[backend]]` tables a `Backends:` block follows, one row for each backend; then lists the locked settings with their reasons |
| `ham config check [--strict]` | Reads the file and sends nothing; prints each problem with its line; exits 0 when clean, 1 for a problem, or 2 for wrong usage; `--strict` also counts a warning as a problem; a clean file prints its path and `ok` |
| `ham config edit` | Opens the file in `$VISUAL`, else `$EDITOR`, else `vi`; then runs `check` |
| `ham config docs` | Prints the settings reference, with engine-owned entries marked by their file; the next section holds the same table |

These commands need no network and no credentials.
`ham config get default_engine` is the one exception: while the key is unset and your config names a stage, it asks the stage for its default engine, at most 5 seconds, and its note names that engine.
A stage that does not answer leaves the note as `default_engine is not set`.
`ham doctor` also prints one `config` line for each file problem.

**The backends of the file.** With one `[[backend]]` table or more ([Several backends](#several-backends)), `ham config` and `ham config show` also list every backend in config order. The `default` backend of the top-level keys comes first when the file sets `apiEndpoint`. Each backend has its alias, `apiEndpoint`, `region`, `awsProfile` and `customerContent`, with `(not set)` for a key the table leaves out (a table without `alias`, which `ham config check` flags, reads `(no alias)`, and its JSON `alias` is null), and `(default)` marks the backend that `default_backend` names. `ham config` prints them after the keys, one `backend <alias>` line each, as for a file with a `default` backend `work` and a table `spare`:

```text
backend work (default): apiEndpoint = https://<api-id>.execute-api.us-west-2.amazonaws.com/direct, region = us-west-2, awsProfile = work, customerContent = true
backend spare: apiEndpoint = https://<other-api-id>.execute-api.us-east-1.amazonaws.com/direct, region = (not set), awsProfile = spare, customerContent = false
```

`ham config show` prints the same rows in a `Backends:` block after the settings rows. Each row is indented and has no `backend` word, for example `  work (default): apiEndpoint = ...`. With `--json`, both commands add `backends`: one object for each backend with `alias`, `apiEndpoint`, `region`, `awsProfile` (null when not set), `customerContent` and `default` (true for the backend that `default_backend` names). A config with no `[[backend]]` table prints what it printed before, with no backend line and no `backends` member. The rows come from the file alone, and no stage is asked.

### The settings, key by key

The table below is the output of `ham config docs`.
The Takes effect column says when a change applies.
`now` means at once.
`next run` means at the start of the next run.
`next composer` means at the next New run screen.
`restart` means after you restart ham.

<!-- ham-settings:begin -->
| Key | Type | Default | Flag | Environment variable | Takes effect |
| --- | --- | --- | --- | --- | --- |
| `apiEndpoint` | text | none | none | none | restart |
| `region` | text | AWS chain | none | `AWS_REGION` (the file wins) | restart |
| `awsProfile` | text | AWS chain | none | `AWS_PROFILE` (the file wins) | restart |
| `defaultRepo` | text | none | `--repo` | none | next composer |
| `downloadDir` | text | current folder | none | `HAMH_DOWNLOAD_DIR` (wins over the file) | restart |
| `defaultModel` | model id or alias | Claude Sonnet 5.5 | `--model` | `HAMH_MODEL` | next run |
| `inputWaitMinutes` | whole minutes, 0 to 43200 | 30 (terminal), 0 (script) | `--input-wait` | `HAMH_INPUT_WAIT` | next run |
| `mouse` | true, false or "auto" | on | none | `HAMH_NO_MOUSE` (forces off) | restart |
| `reportTests` | true or false | on | none | none | next run |
| `run.goal` | true or false | stage default (on) | `--goal on\|off` | none | next run |
| `run.rules` | true or false | on | `--no-rules, --rules <dir>` | none | next run |
| `run.skills` | true or false | on | `--no-skills, --skills <dir>` | none | next run |
| `research.enabled` | true or false | stage default | `--research, --no-research` | none | next run |
| `ui.notify` | true or false | off | none | `HAMH_NOTIFY` (wins over the file) | now |
| `ui.bell` | true or false | on | none | none | now |
| `ui.mascot` | auto, ascii or off | auto | none | `HAMH_NO_MASCOT` (forces off) | now |
| `run.report_command_minutes` | whole minutes, 0 to 465 | 5 (the stage's own limit) | none | none | next run |
| `run.stall_calls` | whole calls, 5 to 1000 | 30 calls | none | none | next run |
| `run.stall_window_minutes` | whole minutes, 1 to 240 | 20 minutes | `--stall-window-minutes <minutes>` | none | next run |
| `run.stall_min_calls` | whole calls, 1 to 100 | 10 calls | none | none | next run |
| `run.command_grace_minutes` | whole minutes, 0 to 1440 | 120 minutes | `--command-grace-minutes <minutes>` | none | next run |
| `run.final_message` | true or false | on | none | none | next run |
| `run.lifecycle_flow` | auto, full or quick | auto | none | none | next run |
| `run.review_round` | auto or off | auto | none | none | next run |
| `run.compute` | auto, microvm or instances | auto | `--compute auto\|microvm\|instances` | none | next run |
| `run.stall_new_calls` | whole calls, 0 to 1000 | 100 calls | none | none | next run |
| `run.cargo_no_debug_info` | true or false | on | none | none | next run |
| `run.cargo_no_incremental` | true or false | on | none | none | next run |
| `run.exclude_target_dir` | true or false | on | none | none | next run |
| `run.outside_checkout_note` | true or false | on | none | none | next run |
| `ui.deprecation_notices` | true or false | on | none | `HAMH_NO_DEPRECATION_NOTICES` (forces off) | restart |
| `ui.mascot_motion` | true or false | on | none | none | now |
| `run.max_run_hours` | whole hours, 1 to 720 | 24 hours | `--max-run-hours <hours>` | none | next run |
| `run.provider_sharing` | true or false | off | `--provider-sharing on\|off` | none | next run |
| `defaultBackend` | text | none | none | none | restart |
| `customerContent` | true or false | no | none | none | restart |
| `ui.copy_limit_kib` | whole KiB, 1 to 1048576 | 64 KiB | none | none | restart |
| `run.max_interrupts` | whole interrupts, 0 to 1000 | 5 interrupts | none | none | next run |
| `run.max_questions` | whole questions, 0 to 1000 | 3 questions | none | none | next run |
| `run.max_fresh_sessions` | whole fresh sessions, 0 to 1000 | 3 fresh sessions | none | none | next run |
| `research.max_file_mib` | whole MiB, 1 to 64 | 1 MiB | none | none | next run |
| `research.max_unpacked_mib` | whole MiB, 1 to 1024 | 200 MiB | none | none | next run |
| `research.max_run_mib` | whole MiB, 1 to 2048 | 300 MiB | none | none | next run |
| `run.container_signals` | signals separated by semicolons, default or none | default | `--container-signals <signals>` | none | next run |
| `defaultEngine` | an engine id | cline | `--engine <name>` | none | next run |
| `updateSource` | text | https://github.com/aws-samples/sample-hyperscale-agent-meta-harness.git | none | none | now |
| `run.copy_every_minutes` | whole minutes, 1 to 60 | not set | none | none | next run |
| `run.copy_every_seconds` | whole seconds, 15 to 3600 | 15 seconds | none | none | next run |
| `run.delivery_note` | true or false | on | none | none | next run |
| `run.recover_after_stop` | true or false | on | none | none | next run |
| `ui.update_notice` | true or false | on | none | `HAMH_NO_UPDATE_NOTICE` (forces off) | now |
| `run.remove_earlier_records` | true or false | on | none | none | next run |
| `run.prompt_as_goal` | true or false | on | none | none | next run |
| `run.prompt_help` | true or false | on | none | none | next run |
| `run.memory_guard` | true or false | on | none | none | next run |
| `run.memory_guard_floor_mib` | whole MiB, 128 to 2048 | 1024 MiB | none | none | next run |
| `run.memory_guard_every_ms` | whole ms, 50 to 500 | 100 ms | none | none | next run |
| `run.idle_timeout_retries` | whole retries, 0 to 6 | 1 retry | none | none | next run |
| `run.content_filter_switch` | true or false | on | none | none | next run |
| `run.content_filter_lower_effort` | true or false | on | none | none | next run |
| `run.content_filter_other_vendor` | true or false | on | none | none | next run |
| `run.pr_into_base` | true or false | on | none | none | next run |
| `run.wait_for_stage_update` | true or false | on | none | none | next run |
| `run.keep_uploads` | true or false | off | `--keep-uploads` | none | next run |
| `run.secret_repair` | true or false | on | none | none | next run |
| `ui.signed_links` | true or false | on | none | `HAMH_NO_SIGNED_LINKS` (forces off) | now |
| `run.runway_ask_hours` | whole hours, 0 to 720 | 24 hours | none | none | now |
| `run.same_ticket` | allow, warn or refuse | warn | none | none | next run |
| `run.watch_session` | a session name | not set | `--session` | none | next run |
| `run.allowed_models` | model ids or aliases separated by commas | none | none | none | next run |
| `run.delivery_workflow_files` | true or false | off | none | none | next run |
| `run.silence_minutes` | whole minutes, 1 to 60 | the stage's value | `--silence-minutes <minutes>` | none | next run |
| `engine.preview` | a list of engine ids | none | none | none | next run |
| `context.window_tokens` | positive whole number or `max` (in `engines/cline.toml`) | `max` | none | none | next run |
<!-- ham-settings:end -->

The key `ui.deprecation_notices` controls every compatibility notice that `ham` prints and defaults to on.
You turn notices off with `ham config set ui.deprecation_notices off`; `HAMH_NO_DEPRECATION_NOTICES=1` forces them off whatever the setting says.

### How the settings reach a run

For each setting, the first source that is set wins.
A flag comes first.
An environment variable comes next.
The file comes next.
The built-in default comes last.

`region` reads the file before `AWS_REGION`.
`awsProfile` reads the file before `AWS_PROFILE`.
`downloadDir` has no flag.
`HAMH_DOWNLOAD_DIR` wins over the file.
`HAMH_NO_MOUSE` keeps the mouse off whatever the file says.
`HAMH_NO_MASCOT` keeps the mascot off whatever the file says.
When set, `HAMH_NOTIFY` wins over `ui.notify`.

A blank value counts as unset.
A wrong value that is set causes an error.
The error names the source.
ham never falls through to a weaker source.

`run.goal` has the one-run flag `--goal on|off`.
`research.enabled` has the one-run flags `--research` and `--no-research`.
`run.rules` has the one-run flags `--no-rules` and `--rules <dir>`.
`run.skills` has the one-run flags `--no-skills` and `--skills <dir>`.
These flags win over the file.

`run.rules = false` works like `--no-rules`.
It sends no skills either.
`run.skills = false` works like `--no-skills`.
`--rules <dir>` names a folder and wins over `false`.
`--skills <dir>` names a folder and wins over `false`.

The five keys `run.stall_calls`, `run.stall_window_minutes`, `run.stall_min_calls`, `run.command_grace_minutes` and `run.final_message` move the limits of the stall rule `round-no-progress` and the switch of the last turn that rule gives Cline for its final message (see “The goal loop”).
Of the five, two have a flag: `--stall-window-minutes <minutes>` sets the window for one run and `--command-grace-minutes <minutes>` the grace of a running command; each wins over its key in the file (see "Options for one run").
A key you leave out sends nothing, and the stage's own value applies.
A run with the goal loop switched off sends none of them, and it refuses both flags.

`run.stall_new_calls` has no flag and no environment variable.
A model that reads and plans before it edits makes no file change for as long as the task is large, and the stall rule could not tell that from a loop.
So a tool call that brings something new is not counted toward `run.stall_calls` and `run.stall_min_calls`: its input is unlike that of every earlier call of the run, its answer has at least 3 lines that no earlier answer had, and it succeeded.
The key is how many such calls go uncounted between two changed files; a changed file gives the whole number back.
`0` counts every call, as the rule did before.
It is sent as the request member `goal.newCalls`; a key you leave out sends nothing, and the stage's own value, 100, applies.
A run with the goal loop switched off sends none of it.

`run.lifecycle_flow` has no flag and no environment variable, and a run does not send it.

`run.review_round` has no flag and no environment variable.
`off` sends the request member `review` as `{"mode":"off"}` and nothing else, so the review file is not sent.
`auto`, and no setting, send the review file when you have one and nothing when you have none (see “review.md and the review round”).

`run.compute` picks the machine the session runs on. It takes `auto` (the default), `microvm` or `instances`.
`microvm` is the normal session with 2 vCPU.
`instances` is one EC2 machine per session with many CPUs and a large disk, where the stage has them. The first call of such a session takes about a minute and a half longer.
Choose `microvm`, which runs as the user `agent`, when the repository's checks need Docker, need to switch users or open `/`. With `instances`, the engine runs as the user nobody (65534): programs that refuse root work, it cannot switch users, the session has no Docker socket, and its sandbox opens only the run's folders and the system folders, so a program that opens or lists `/` gets `Permission denied`. bubblewrap (`bwrap`) is installed in both kinds of session, but it cannot start in an `instances` session: the engine there cannot make a user namespace (`unshare -U true` answers "Operation not permitted"), and its Landlock sandbox refuses mounts. So a check that needs a sandbox of its own, such as bubblewrap, is a NOT RUN line there: run it on a machine that can run it. `ham` says this on stderr when a start asks for `instances`. The Limits table lists more under "Checks a session cannot run".
`auto` lets the stage decide.
The flag `--compute auto|microvm|instances` sets it for one run and wins over the file.
`microvm` and `instances` are sent as the request member `compute`, as `{"mode":"instances"}`; `auto` and no setting send nothing, so the request is the one an older version of ham sends.
A stage without the kind you ask for refuses the run at the start and says so.
A repository whose checks start containers stays on the microVM.
The Instances machine cannot run containers, so when the session could land there, the stage looks in the repository the run starts from for a container signal: a Testcontainers dependency in a build file, a docker compose file, or a line of `.ham/test-command` that runs `docker` or `docker-compose`.
With a signal, `auto` runs on the microVM whatever the stage prefers. A request for `instances` ends the run before any machine starts, with a message that names the signal, the file and, for a signal that reads the file, the line that matched, and the ways out, the shortest first: `--container-signals none` for this run, `--compute microvm` (or `auto`), or a `run.container_signals` without that signal.
Such a run ends `blocked` at once, after one refused start: no session runs, none is counted as lost, and its label is "Cline did not start". Its reason says that the run was refused at its start and gives the message above.
The stage checks the repository only after the start is accepted: the files `--attach` uploads (each one that does not fit in the request) are uploaded first, so a refused run has uploaded them already. The start line says `active` (`--no-follow` exits with code 10), and the run then shows `blocked` with that reason (`ham watch <runId>` exits with code 12).
A repository with no signal keeps the choice described above.
The check reads the files the run starts from, so a new repository, an empty start and anything the session adds later cannot trigger it.

`run.container_signals` is the list of those signals. It is one line of entries separated by semicolons. With no setting, the built-in list is in force.
An entry is one or more file names separated by commas, then optionally the word `contains` and a text, as in `pom.xml, build.gradle contains testcontainers`, or the word `runs` and one command word, as in `ci/test.sh runs podman`.
A name with no slash matches a file of that name at any depth, so `pom.xml` also names the `pom.xml` of a folder below the root. A name with a slash is read from the root of the repository (`.ham/test-command`, `deploy/**/*.yml`), and a name that starts with `./` names the root only.
`*` and `?` stand for characters inside one folder name, and `**/` for any number of folders.
The text is looked for in the file without regard to the case of ASCII letters.
`runs` reads each line of the file as a line of `.ham/test-command` is read: blank lines and `#` comments are passed over, and a leading `setup:` is taken off. It looks for the command as one word of a line, as written.
Words are split at spaces and at `;`, `&`, `|`, `(`, `)`, `<`, `>` and the backquote, quote marks are taken off their ends, and a word that is an absolute path counts by its last part.
So `docker compose run tests`, `sudo docker run app`, `bash -c "docker compose up"` and `/usr/bin/docker run app` run `docker`, and `pytest -q tests/test_dockerfile.py` and `cat docker/Dockerfile` do not.
An entry with neither `contains` nor `runs` matches by file name alone.
A stage that predates `runs` refuses a run whose list has a `runs` entry and names the entry; take the entry out or update the stage.
The word `default` as an entry stands for the built-in list, so `default; Gemfile contains testcontainers` adds one signal and keeps the later improvements of the list. The word `none`, alone, turns every signal off.
`ham config set run.container_signals "<line>"` checks the line before it writes it.
The list is sent in the request member `compute` as `containerSignals`, also when the mode is `auto`; with neither the setting nor `--container-signals` nothing is sent, so the request is the one an older version of ham sends.
The built-in list, one entry per line:

```
pom.xml, *.gradle, *.gradle.kts, *.versions.toml, build.sbt contains testcontainers
go.mod contains testcontainers
requirements*.txt, requirements*.in, constraints*.txt, pyproject.toml, setup.py, setup.cfg, Pipfile, environment.yml contains testcontainers
package.json contains testcontainers
*.csproj, *.fsproj, *.vbproj, Directory.Packages.props, Directory.Build.props, packages.config, paket.dependencies contains testcontainers
Cargo.toml contains testcontainers
Gemfile, composer.json, mix.exs contains testcontainers
docker-compose.yml, docker-compose.yaml, docker-compose.*.yml, docker-compose.*.yaml, compose.yml, compose.yaml, compose.*.yml, compose.*.yaml
.ham/test-command runs docker
.ham/test-command runs docker-compose
```

Lock files are not signals, because their entries are often transitive.
The message of a refused `instances` run shows the first line that matched, with tokens hidden and cut to 120 characters; a signal found by its file name alone shows no line.
A signal is a hint: a compose file kept for local development also keeps a repository on the microVM, and container use that no file shows is not found. A run that must use `instances` for such a repository sets the list to `none` (or to a list without that signal) first, for that run alone with `--container-signals` or for every run with the setting.
The flag `--container-signals <signals>` takes the same text as the setting, sets the list for one run and wins over the file. It does not write `config.toml`, so the next run, for this project or another, sends the list of the file again (see "Options for one run").

#### A project with sample build files on Instances

Some repositories hold build files that their own checks never run: a sample `pom.xml` under `fixtures/` that a test reads as data, or a compose file kept for local development.
Such a file matches a signal, so a run with `--compute instances` ends before any machine starts, and an `auto` run stays on the microVM.
When the project's checks start no container, start its runs with the signals turned off for that run alone:

```sh
ham "Build and test the workspace" --repo cc:<name> --direct --compute instances --container-signals none
```

When the project's own checks do use containers through some files, name only those for the run, for example `--container-signals "go.mod contains testcontainers; compose.yml"`: the other signals of the built-in list are then off for that run.
`ham continue <runId>` and the Options box of the New run screen take the same flag, and `ham resume` sends the run's own request again, so a resumed run keeps the list it was started with.
The setting `run.container_signals` and every run you start without the flag stay as they were. Use the setting only when every repository you run from this client should have the same list.

`run.cargo_no_debug_info`, `run.cargo_no_incremental`, `run.exclude_target_dir` and `run.outside_checkout_note` turn off four defaults of the session.
Each one is on unless you set it to `false`, and none has a flag or an environment variable.
`run.cargo_no_debug_info = false` leaves cargo's debug-information setting to cargo and to the repository's own profiles: the session then does not set `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`.
With them set, cargo builds the dev and test profiles without debug information, which keeps `target/` small and links fast on a small machine.
`run.cargo_no_incremental = false` leaves `CARGO_INCREMENTAL` unset in the same way.
`run.exclude_target_dir = false` leaves `target/` out of the repository's local exclude list.
By default the harness lists `target/` there, so the commit it makes at the end of the run never takes up build output; a file the repository already tracks stays tracked.
Whatever this setting says, the harness also lists install and build output there (issue 1345): `node_modules/` in any folder, and `/build/` (the `build` folder at the top of the repository) when the commit the session starts on has no file in that folder.
A repository that commits files in its top-level `build` folder keeps that folder as it is.
So the end commit and every saved copy of the work, the copy that `ham pull <runId> --snapshot` downloads included, leave untracked installed packages and that build folder out: after you download a copy, install the packages again.
To keep one of these folders in the run's commits, add `!node_modules/` or `!/build/` to the repository's own `.gitignore`: git reads `.gitignore` before the local exclude list.
A file a commit tracks stays in the end commit and in every copy that stands on that commit or a later one, also a file that Cline commits under one of these folders with `git add -f`.
A file that Cline stages there with `git add -f` and has not committed yet is in the end commit and in every copy made after it was staged.
When the harness cannot read or put in these files (git refuses a tracked path, such as a folder where the index tracks a file, or the file of paths cannot be read or written), the copy is saved without them, the worker log says so once, and the next copy tries again. One refused path keeps only its own folder's files out: the files under the other listed folders still reach the copy.
`run.outside_checkout_note = false` leaves the sentence "Work outside this checkout is not a blocker: report it as NOT DONE lines and finish the rest." out of the goal text and out of the prompt that restarts a quiet loop.
A value of `false` is sent as the request member `build` (`{"cargoNoDebugInfo":false}`, `"cargoNoIncremental"`, `"excludeTargetDir"`) or as `outsideCheckoutNote` in the `goal` member; `true` and no setting send nothing, so the request is the one an older version of ham sends.
`run.delivery_note` is a fifth switch of the same kind.
`run.delivery_note = false` leaves out the block on how the run delivers that the harness puts before your prompt, so your prompt is the first thing Cline reads.
The block's sentence on the DOX starter commit goes with it. The starter itself stays unless the first line of your starter is `DOX off` or your request bans the file by naming `AGENTS.md`, as `Write no AGENTS.md docs.` does.
It is sent as the request member `deliveryNote`; `true` and no setting send nothing.
`run.recover_after_stop` is a sixth.
On, when a session of a run is stopped from outside or stops answering, the service reads that session's own storage back before the next session starts, and it uses those files only when its checks of their lineage and content pass.
When it does not use them, the run says why, and `ham pull <runId> --read-back <n>` downloads them.
A stop the worker hears of ends the wait for the session early.
A session on Instances compute has no storage of that kind: the service makes no read for it, does not act on that notice, calls the session lost after 600 seconds and starts the next session from the last saved copy.
`run.recover_after_stop = false` switches both off: the service makes no read and does not act on that notice, calls a stopped session lost after 600 seconds and starts the next session from the last saved copy.
The saved copies are kept either way.
It is sent as the request member `recoverAfterStop`; `true` and no setting send nothing.
`run.remove_earlier_records` is a seventh.
On, a follow-up of a run that reported done starts without the lifecycle records of that run (see “Start a follow-up run”).
`run.remove_earlier_records = false` leaves them where they are.
Off is sent as the request member `removeEarlierRecords: false`, in a follow-up and in a first request.
`run.prompt_as_goal` is an eighth.
On, the goal the engine works toward is your first prompt with the messages you send after it (see “The goal loop”).
`run.prompt_as_goal = false` gives the engine the fixed goal sentence "Finish the task you were given." in its place, the goal then quotes none of your messages, and a message whose first word is Stop no longer ends the goal loop (see “Messages to a working Cline”).
Off is sent as `promptAsGoal: false` in the request member `goal`; `true` and no setting send nothing.
`true` and no setting send nothing, and the service then decides from how the earlier run ended.
A first request carries the member only with the switch off, and a stage of an earlier release refuses it then (see the table of messages).
On, a first request whose tree holds an earlier run's records starts without them too (see “An earlier run's records in a new run”).
A run with the goal loop switched off sends no `outsideCheckoutNote`.
The machine is chosen when the session starts and does not change for the run.
`ham rules init` reads it and installs the matching text of the lifecycle contract as the rule `10-lifecycle.md` (see “Choosing a flow”).

The command line uses one function to choose run settings.
The New run screen uses that same function.
A follow-up run also uses that function.
A file key therefore reaches all three.

Follow-ups read the file fresh when they start.
That holds for `ham continue` and for the follow-up in the terminal app.
Follow-ups do not inherit flags from the run they continue.

`goal` stays unset in the request while its key is unset.
`research` also stays unset while its key is unset.
The stage then decides those settings.
The table calls this "stage default".

### What a change writes

`set` and `unset` rewrite only the line they name.
Your comments stay unchanged.
The order of your keys stays unchanged.
Every other byte stays unchanged.

Setting a key to its current value writes nothing.
The file's modification time also stays unchanged.

`unset` removes the key without writing its default.
A later change to that default then reaches you.
Removing a table's last key also removes the empty table.
When no table key remains, ham removes `configVersion` too.
Earlier ham builds can then read the file again.

The eleven top-level keys use `key = "value"` on one line.
This keeps `setup.sh` and other tools that read those lines working.

A new file is private, with mode 0600.
ham follows a symbolic link at the config path.
The link stays a link.
Its target must be a regular file.

ham writes a temporary file in the same folder.
A rename then replaces the file.
Just before renaming, ham reads the file again.
It compares those bytes with the bytes it first read.
If they differ, ham writes nothing and prints `config.toml changed on disk; reloaded; nothing written`.
Run the command again.

This check narrows a race between two writers.
It is not a lock.
When two writers rename nearly together, the last rename wins.
ham makes no lock file.

ham never overwrites a file that is not valid TOML.
For such files, `set` and `unset` exit 1 without writing.
For a bad key, ham patches around it.
ham then prints what is still wrong.

The composer's `d` key saves the shown model as default.
That key uses the same write method.
`/config set` in the message box uses that method too.
The Settings screen also uses that method.
All three keep your comments.

You can edit the file by hand.
Run `ham config check` afterwards.

### Older and newer versions of ham

Setting any of the sixty table keys adds a table.
It also adds `configVersion`, and so do `defaultBackend`, `customerContent` and a `[[backend]]` table.
Older ham builds refuse a file that holds a table.
They report `unknown field`.
Those builds also refuse `ham config unset`.
Fix the file by hand or with a current ham.

The Settings screen shows a note before adding the first table.
It then waits for a second Enter.
`ham config set` prints its note after writing, on standard error.
The real note carries your ham version number:

```text
ham: note: ham versions before v<this version> refuse this file. To go back, run `ham config unset <key>` or delete the `[table]` and `configVersion` lines.
```

To restore the older form, run `ham config unset <key>` for each table key.
Or delete the table and `configVersion` lines by hand.
A build from before the tables can read a file that holds only the nine top-level keys.

You avoid this problem if you never set a table key.
ham never rewrites your file on upgrade.

A file from a newer ham has a higher `configVersion`.
Your ham reads the keys it knows.
It warns about each key it does not know.
It changes nothing in that file.
A command that wants to change it prints `config.toml was written by a newer ham (configVersion 2); update ham (run ham update) to change it. Nothing was written`.

An unknown key or table outside `[ui]` may steer a run.
For such a file, your ham refuses to start a run.
It also refuses `ham models` and `ham runs`.
The message ends with `Update ham (run ham update), or remove those keys`.
An unknown key inside `[ui]` causes only a warning.
`ham config get`, `show`, `check`, `edit` and `docs`, and `ham doctor`, still run on such a file.

### Settings that no file can change

The harness fixes some settings.
No key, file, or flag changes them.
`ham config show` lists seven classes with their reasons.
The Settings screen lists the same classes in this order.

| Class | Reason |
| --- | --- |
| Credentials and identity | The harness supplies credentials itself; this cannot be set |
| Provider, model, endpoint | The model, provider, and limits come from the run's model; use `--model` or `default_model` |
| Telemetry and update | Telemetry and updates are off for every run and stay off |
| Processes and paths | This would run code or move a protected folder; not available |
| Permissions | The harness sets the approval mode for the run |
| Network | The stage sets network access |
| Owned elsewhere | Set this in `config.toml` or with the flag |

### Engine settings

Each engine has its own file in `engines/`.
Cline's `engines/cline.toml` holds the settings described in the next sections.
`engines/opencode.toml` holds one setting, the command time limit.
'The OpenCode setting' describes it.
`ham engine opencode show`, `check`, `set` and `unset` work on it.
You need no engine file.
Apart from the OpenCode command time limit, a run with no engine file is the run you started before.

#### The engine file

Your engine file is `~/.config/ham/engines/cline.toml`.
If `$XDG_CONFIG_HOME` is set and not empty, use `$XDG_CONFIG_HOME/ham/engines/`.
That folder sits beside `config.toml`.

Your client file, `config.toml`, holds settings for ham itself.
ham keeps that file on your computer and does not send it.
Your engine file holds values sent with every run you start.
The stage places those values where Cline reads them.
Your comments stay on your computer.
Only the values are sent.

With no engine file, your run sends no engine settings.
An empty file has the same effect.
A file with only `schema = 1` has the same effect.
A file with only empty tables also has the same effect.
In each case, you get exactly the run you started before.

Once you add a setting, your file needs `schema = 1`.
Without that line, ham refuses the file.
The message tells you to add it as the first line.
A schema number above 1 is refused.
The message says your file uses a newer schema.
It tells you to update ham (run `ham update`) or change the file.

Your file must be UTF-8 text.
It can be at most 64 KiB.
It must contain no NUL byte.
It must have no byte-order mark.
Put your settings in `[reasoning]`, `[commands]`, `[context]`, and `[tools]` tables.

```toml
# ~/.config/ham/engines/cline.toml
schema = 1

[reasoning]
effort = "high"

[commands]
timeout_seconds = 900

[context]
compaction = "agentic"
compaction_trigger = 0.85
window_tokens = 32000

[tools]
disable = ["fetch_web_content"]
```

#### The Cline settings

You can set the six settings in this table.
The Settings screen also has them in the `Cline engine` group.

| Key | Type | Allowed | Default | What it does |
| --- | --- | --- | --- | --- |
| `reasoning.effort` | one word | `default`, `off`, `low`, `medium`, `high`, `xhigh` | `default` | How hard the model thinks before it answers. |
| `commands.timeout_seconds` | whole seconds | 1 to 1800 | 600 | How long one shell command may run before Cline stops it. |
| `context.compaction` | one word | `agentic`, `basic`, `off` | `agentic` | How Cline shortens a long conversation. |
| `context.compaction_trigger` | share of the context window | 0.10 to 0.99 | 0.9 | The share of the context window at which a compaction starts. |
| `context.window_tokens` | tokens | positive whole number or `max` | `max` | Caps the context window for the next run. |
| `tools.disable` | list of words | `spawn_agent`, `fetch_web_content` | empty | Tools Cline may not use in the run. |

- `reasoning.effort` sets the model's reasoning level for each run.
  `default` uses the level chosen for the model.
  See the section 'Reasoning is on by default'.
  `off` passes no reasoning argument to Cline.
  GLM 5.3 still uses `low` when you choose `off`.
  `low`, `medium`, `high`, and `xhigh` set that level for the run.
  `none`, `minimal`, and `max` are refused.
- `commands.timeout_seconds` limits how long one shell command can run.
  Cline stops the command when that time runs out.
  Cline's own limit is 600 seconds.
- `context.compaction` sets how Cline shortens a long conversation.
  `agentic` summarizes it, `basic` trims it, and `off` ends a run that overflows its context.
- `context.compaction_trigger` sets the share of the context window that starts a compaction.
  The setting is unused while compaction is `off`.
  The run says each compaction as a notice line when the prompt it happened in is answered: why Cline compacted, Cline's estimate of the tokens before and after, and the messages before and after.
  The first such line of a prompt also names the trigger and the window, so you can check that `context.compaction_trigger` took effect; a prompt that ends in an error reports no compaction.
  When Cline does not know the window, the line names the trigger as a share of the context window.
  Cline compares its own estimate with the trigger, so a count before the compaction that is below the trigger times the window does not mean the trigger failed.
  In the run's events each line is a `turn.progress` event of kind `notify` with the reason `compaction`.
  A compaction keeps only the summary Cline writes of the earlier conversation, so the harness keeps your prompt and your messages where Cline can read them again; the section on what the run keeps of your prompt and messages says where.
- `context.window_tokens` can lower the input window Cline uses. Use a positive whole number, or write `window_tokens = "max"` under `[context]` to use the proven limit, just as when the setting is absent.
  The stage refuses a number larger than the selected model's context window and names the model and its window. A smaller window on any of the run's routes still takes precedence.
  Run `ham engine cline set context.window_tokens 32000` or edit **Context window** in Settings. Change the engine file, not `config.toml`.
- `tools.disable` lists tools Cline may not use in your run.
  Its members are `spawn_agent` and `fetch_web_content`, each at most once.
  Your list adds to the stage's own list of switched-off tools.
  It never removes a tool from that list.

Both ends of a fixed range are allowed.
A value outside a fixed range is refused, never clamped. The context window also respects the runtime limit of the routes.
Each value is a number in a range, a member of a closed set, or a list of such members.
A value cannot hold free text.

These limits apply to the settings ham sends.

The member that ham sends, with its engine name, schema and settings, is at most 4,096 bytes.
Tables and lists nest at most 3 levels.
The settings hold at most 64 values.
A text value is at most 64 bytes.

#### The OpenCode setting

Your OpenCode engine file is `~/.config/ham/engines/opencode.toml`.
It sits beside the Cline file and follows the rules in 'The engine file'.
It holds one setting.

| Key | Type | Allowed | Default | What it does |
| --- | --- | --- | --- | --- |
| `commands.timeout_seconds` | whole seconds | 1 to 1800 | 600 | How long a shell command that sets no time limit of its own may run before OpenCode stops it. |

```toml
# ~/.config/ham/engines/opencode.toml
schema = 1

[commands]
timeout_seconds = 900
```

OpenCode stops a shell command after 120 seconds when the command names no limit of its own.
That is too short for most builds and test runs.
Every OpenCode run therefore gives such a command 600 seconds, the same time a Cline run has.
You change nothing to get it.
Set `commands.timeout_seconds` to use another limit from 1 to 1800 seconds.
The two engines differ in one point.
On Cline the limit is the most any command gets.
On OpenCode the model can name a limit of its own for a command, longer or shorter, and OpenCode then uses that one.
If OpenCode does not take the run's limit in a session, the run goes on and a notice says so once.
The run can show one of three notices about the limit:

- `This run's command time limit of 600 seconds could not be placed for OpenCode. Commands that set no time limit of their own are stopped after 120 seconds.`
  The harness could not place its own default before OpenCode started.
- `OpenCode has not confirmed this run's command time limit of 600 seconds. If it is not in force, commands that set no limit of their own stop after 120 seconds.`
  OpenCode started and did not say in time that it took the limit.
- `OpenCode stopped a command after 120 seconds, not after this run's 600: the command time limit was not applied to it.`
  OpenCode stopped a command that named no limit at another number than the run's.

Use `ham engine opencode set commands.timeout_seconds <seconds>` or the `Command time limit` row of the Settings screen.
The Settings screen shows that row in the `OpenCode engine` group while `default_engine` is `opencode`.
The other four keys of the Cline file are not OpenCode settings.
ham refuses them in `engines/opencode.toml` and sends nothing.

#### Reasoning is on by default

Reasoning is on for every run.
You change no setting to get it.

| Model | Level when you keep `default` |
| --- | --- |
| GPT-6.1 Sol | `xhigh` |
| GPT-6 Astra | `xhigh` |
| GPT-6.2 Sol | `xhigh` |
| GPT-6.2 Astra | `xhigh` |
| Claude Opus 5.5 | `high` |
| Claude Sonnet 5.5 | `high` |
| GLM 5.3 | `high` |
| Claude Fable 5.2 | `high` |

Set `reasoning.effort` in the engine file `engines/cline.toml`.
Use `ham engine cline set reasoning.effort <word>` to change that setting.
You can also change it through the Settings screen.
The `Reasoning effort` row sets the reasoning level.
It shows `model default` when the file leaves the key unset.
Enter cycles through `default`, `off`, `low`, `medium`, `high`, and `xhigh`.
Then the cycle starts again.
`default` uses the model's level from the table.
You cannot set a level for one run from the command line.

`off` sends no reasoning request to Claude Opus 5.5 or Claude Sonnet 5.5.
It also sends no reasoning request to GPT-6.1 Sol, GPT-6 Astra, GPT-6.2 Sol or GPT-6.2 Astra.
GLM 5.3 cannot switch reasoning off.
With `off`, GLM 5.3 receives `low`.
Bedrock rejects `none` on every route.

The level stays the same for the whole run.
It is the level of the model the run started on, also after a switch to another model.

`xhigh` takes longer and costs more than `high`.
A long reasoning turn of Claude Opus 5.5 or Claude Sonnet 5.5 at `xhigh` can run into the engine's idle limit (the harness sets it to the stage's silence limit less two minutes, 780,000 ms by default, and it ends a turn that goes that long without a stream event; Claude Opus 5.5 can reach it at the default `high` too, on long work in a large context), and GLM 5.3 can end without an answer at `xhigh`. Claude Fable 5.2 thinks without a stream event for minutes on a long problem, and its long test turns ended in the provider's content filter. That is why these models default to `high`.
You can still request `xhigh` for these models in `engines/cline.toml`.

#### The engine commands

You can use these commands without a network or credentials.
They work with your local engine file.

| Command | What it does |
| --- | --- |
| `ham engine cline init` | Writes a template: `schema = 1` and every setting commented out. It never changes a file that exists. |
| `ham engine cline show` | Prints the path, the size, the file sha256, the settings hash and each setting with its line. |
| `ham engine cline check` | Reads the file and prints the problems it finds, each with its line. |
| `ham engine cline edit` | Opens the file in your editor, then runs `check`. |
| `ham engine cline set <key> <value>` | Writes one setting. A list takes words separated by commas. |
| `ham engine cline unset <key>` | Removes one setting. |
| `ham engine cline import <file>` | Checks the file you name and copies it to `engines/cline.toml`. Add `--replace` to replace a file that exists. |

A command ends with exit 0 when it did what you asked.
It ends with exit 2 when it refused: a file the check refuses (a syntax error included), a value out of range, a file you name that is not there, or an engine with no settings in this build.
`init`, `show`, `check`, `edit` and `import` end with exit 1 when they cannot read or write the file at all.
`set` and `unset` end with exit 2 for every error.
A refused `set` prints `Nothing was written.` and changes nothing.

For example, `ham engine cline set reasoning.effort high` writes `effort = "high"` under `[reasoning]`.
`ham engine cline set tools.disable spawn_agent,fetch_web_content` writes a list of two tools.

Add `--json` to print the result as JSON.
Only `cline` has settings. Any other engine name answers `no settings schema in this build yet`.

`set` and `unset` change only the line you name.
Both commands keep your comments.
On a missing file, `set` writes `schema = 1` first.
`unset` removes the key.
It does not write the default.

Before renaming, a write re-reads your file and compares its SHA-256.
If your file changes on disk, the command prints this message:
`engines/cline.toml changed on disk; reloaded; nothing written`
This check narrows a race.
It is not a lock.

`import` checks the file you name.
It then copies that file's bytes, including comments.
It refuses to replace an existing file unless you add `--replace`.
`init` writes a template with every setting commented out.
It never changes an existing file.
`edit` opens `$VISUAL`, else `$EDITOR`, else `vi`.
It then checks your file.

#### What a run does with your settings

ham reads your file fresh each time you start a run.
This includes command-line starts, including `ham continue`.
It includes starts from the New run screen.
It also includes follow-up runs in the terminal app.

ham uses the same file check as control-api and agentd.
A refused file stops your start.
Nothing is sent.
ham puts accepted values into one request member.
It sends that member with your run.
agentd checks the member again.

Each setting goes where Cline reads it:

- `reasoning.effort` becomes the launch argument `--thinking`.
- For `default` or no setting, the level is the model's own level.
- For `off`, the argument is not added.
- The run summary records the level and where it came from.
- `commands.timeout_seconds` becomes the limit Cline puts on one shell command.
- `context.compaction` goes into the compaction block of Cline's provider file.
- `context.compaction_trigger` goes into that same block.
- `context.window_tokens` caps `settings.contextWindow` in the same provider file without changing the output limit.
- `tools.disable` joins the stage's own list of switched-off tools.
- That list is in a file only root can change.

On OpenCode, `commands.timeout_seconds` becomes the limit of a shell command that names no limit of its own.
Every OpenCode run carries it: your value, or 600 seconds.
agentd places it with the session's configuration, in a folder OpenCode cannot write, and reads it back before OpenCode starts.
When you set the key and the read-back fails, the run ends with the label `OpenCode did not start`.
When you set none and the limit cannot be placed, or OpenCode does not confirm it, the run goes on with OpenCode's own 120 seconds and a notice says so.

agentd sets the telemetry-off and no-auto-update locks after it loads the base settings, so no engine setting can change them.
Your `tools.disable` list joins `disabledTools` in that same root-owned file.
What agentd wrote is read back and compared with what your settings call for, including the parts the stage sets.
A mismatch ends your run before the first model call.
The run ends with the label `Cline did not start`.
The detail names the part that differs.
It never includes a value.

#### Placed, and the settings hash

Placed means agentd wrote a value where Cline reads it.
It also means agentd read that value back.
It does not mean Cline confirmed the value.

With no engine file, your run gets no engine settings.
It posts no engine settings event.
It has no engine settings card.

When settings are placed, your run screen shows a folded card.
Its title looks like this:
`engine settings placed · cline · 3 set · settings hash a1b2c3d4e5f6`
The number of settings and the hash vary.
Select the card and press Space to open it.
You see one `key = value` row per setting.
The conversation shows one line: `Engine settings: 3 placed (settings hash a1b2c3d4e5f6).`

`ham watch` prints the card once as `Engine settings placed for this run`, with the engine and the first 12 digits of the settings hash, and one `key = value` line per setting.
`ham watch --json` lists them in the `engineConfig` member, with `engine`, `sha256` (all 64 digits), `keys` and `settings`.
A run with no engine settings has no such member.
Your run's `engine-config` event lists each key with its value.
`summary.json` records the engine, the schema, the number of keys and the settings hash.
It holds the number of keys and the settings hash, not the key names or the values.

The settings hash is the SHA-256 of the settings as sent.
These settings use compact JSON with every key in sorted order.
Changing only comments leaves the hash the same.
Changing only key order also leaves it the same.
Number forms such as `0.90` and `0.9` give the same hash.
The settings hash is not the checksum of the file.
Your card shows the first 12 digits.

`ham engine cline show` prints your file's path and size.
It prints the `file sha256`.
It prints the `settings hash` with all 64 digits.
It also prints each setting with its line number.
Its hash line reads:
`settings hash: <64 digits>   (the run card shows the first 12 digits)`

#### Follow-up runs

Your follow-up run reads the engine file fresh.
It does not copy the settings of the run you continue.
It uses the same message box and New run screen as other starts.

The confirmation compares your file's settings hash with the earlier card's hash.
When they differ, the confirmation adds this line:
`Engine settings changed since run <id>: the new run sends the file as it is now (settings hash <12 digits>).`
When your file now sets nothing, it adds this line:
`Engine settings changed since run <id>: the file now sets none, so the new run uses the engine's own.`

#### A stage older than your ham

A stage deployed before engine settings existed refuses requests carrying them.
ham shows this message for that answer:
``this stage predates engine settings; run `ham engine cline unset <key>` or update the stage (run ham update; ask the person who runs the stage if that is not you) (keys set: <list>)``

ham never sends the run again without the settings.
A missing setting must not look as though your run received it.
You can remove the keys with `ham engine cline unset <key>`.
Or update the stage with `ham update`. If someone else runs your stage, ask that person to update it.

An older ham build does not read the `engines/` folder.
It starts your runs without these settings.
The runs it starts carry no engine settings, so they have no engine settings card.

#### What is refused

ham, control-api, and agentd refuse the same things.
A key outside the engine's allow-list is refused as not an engine setting.

You cannot set keys in these classes:

- credentials
- provider
- telemetry
- processes
- approvals
- network
- owned elsewhere

A key naming one of these classes gets that class's refusal reason.
The section [Settings that no file can change](#settings-that-no-file-can-change) lists those reasons.

A value outside its range or allowed set is refused.
A value with the wrong type is refused.
A list naming the same member twice is refused.
A file over the limits is refused.

A refusal names the key and the rule.
It never repeats a value.
A plain lowercase key name is repeated in the message, so never put a secret in a key name.
A key with unusual characters is reported as a key with unusual characters.

On the command line, a refused file prints the problems.
It also prints `Nothing was sent.`
The command exits with code 2.
In the terminal app, you see the same text as a notice.

A request from another path can reach control-api with a refused member.
control-api answers 400 with the code `invalid-engine-config`.
It names the problem, the key, and the rule.
It never includes a value.
It writes nothing.

### Several backends

One `ham` can work with several stages, one in each AWS account, and show the runs of all of them in one list. This helps when one account's Bedrock or AgentCore limits slow your runs: you start the next run in another account. Each stage is a full setup in its own account, and a run stays in the account where it started. `ham` talks to each stage itself with its own AWS profile; no service sits between them.

A config with no `[[backend]]` table has one backend, called `default`, made of the top-level `apiEndpoint`, `region` and `awsProfile`. Nothing changes for you: no extra column, no extra line, the same output as before. To add a backend, add a table to `config.toml`, after the other keys:

```toml
configVersion = 1
defaultBackend = "work"

[[backend]]
alias = "work"
apiEndpoint = "https://<api-id>.execute-api.us-west-2.amazonaws.com/direct"
region = "us-west-2"
awsProfile = "work"
customerContent = true

[[backend]]
alias = "spare"
apiEndpoint = "https://<other-api-id>.execute-api.us-east-1.amazonaws.com/direct"
awsProfile = "spare"
```

| Key of a `[[backend]]` table | Meaning |
| --- | --- |
| `alias` | The short name you type after `--backend`: 1 to 32 lower-case letters, digits, `-` and `_`, starting with a letter or digit. `default` is taken by the top-level keys. |
| `apiEndpoint` | The stage address, as for the top-level key. Required. Two backends cannot share an address. |
| `region` | The Region that signs requests. Optional. |
| `awsProfile` | The AWS CLI profile of the account. Optional. Use one profile for each account. |
| `customerContent` | `true` declares that this backend may receive a run marked as customer content. Absent means no. |

`default_backend` (and `defaultBackend` in the file) names the backend a new run starts on when you name none. `customer_content` is the same declaration for the `default` backend.

`ham config` and `ham config show` list the backends of the file and mark the default, so you can check them without opening the file ([The config commands](#the-config-commands)). For the file above, `ham config` ends with:

```text
backend work (default): apiEndpoint = https://<api-id>.execute-api.us-west-2.amazonaws.com/direct, region = us-west-2, awsProfile = work, customerContent = true
backend spare: apiEndpoint = https://<other-api-id>.execute-api.us-east-1.amazonaws.com/direct, region = (not set), awsProfile = spare, customerContent = false
```

**Choosing the backend of a run.** With one backend nothing needs choosing. With two or more:

- Adding `--backend work` to the start command starts the run on `work`. Without `--backend`, a start goes to `default_backend`; with neither, `ham` stops and lists the aliases.
- In the terminal app, the New run screen shows a Backend box. Pick with the arrow keys; Tab reaches it after the Options box. A start with no choice is refused on the screen.
- The New run screen offers the models of the backend its Backend box picks. The first time you pick a backend, the app reads that stage's model list once, in its own account, and keeps it while the app runs; `r` on the Backend box reads it again. While the read is out, the Backend box says `reading the models of spare ...`. The Model box then moves to that stage's default model and engine, unless you set a model or an engine yourself or picked a model by hand. A model the stage does not list is marked `not on the list of this stage`, and a model whose tokens-per-minute quota is 0 in that account is marked `cannot run on this stage: tokens-per-minute quota ... is 0 in account ...` (issue 1212). A start on such a model is refused on the screen with the sentence the stage would answer, and nothing is sent. When the list cannot be read, the screen names the backend and why, offers the models this `ham` lists, and the next pick of that backend reads it again.
- `ham continue <run id>` starts the new run on the backend that holds the old one. So does a follow-up typed on a finished run in the terminal app. With `--backend`, `ham` first asks every backend where the run is and refuses a backend that does not hold it, before anything else is sent: `run <run id> is in backend spare; a follow-up starts where its run is, not on work. Leave out --backend, or name spare`.
- A held start (`--after <run id>`, see [Start a run later](#start-a-run-later)) starts on the backend of the run it waits for, whatever `default_backend` says. A `--backend` that does not hold that run is refused the same way (`... a held run starts where the run it waits for is, not on work ...`), and a run that no backend holds starts nothing: `run <run id>: not found on work, spare`. A start that continues a run of one backend and waits for a run of another is refused, naming both.
- A `--repo cc:<name>` start (or `--check`) that names no backend and follows no run goes to the backend whose allowlist holds the repository, and says so on standard error: `ham: cc:hamh-e2e-demo is on the allowlist of backend spare, so the run starts there; --backend <alias> starts it elsewhere`. `ham` reads the allowlist of every backend at once and gives each 5 seconds; a backend it could not read gets the line `ham: work: allowlist not read: <why>`, and one backend that holds the repository still wins. When two backends hold it, the start is refused with exit code 1 and names both: `cc:hamh-e2e-demo is on the allowlist of backends work and spare; name the one to start on with --backend <alias>`. When none holds it, the start goes to `default_backend` as before. Such a start needs no `default_backend`: `ham` reads the allowlists first, so with no `default_backend` the one backend that holds the repository still takes the start, and only a repository that no backend holds is refused with `there are 2 backends (work, spare) and none is chosen: name one with --backend <alias>, or set default_backend in config.toml` (exit code 1, nothing started). `--backend` overrides the choice and reads no allowlist. Zip-only starts (`--s3-only`) and `--new-repo` starts read no allowlist and go to `--backend` or `default_backend`.
- A stage that refuses the repository of a start (`blocked: ...`, exit code 12) or refuses a check for its allowlist or its rule of repository names (`refused`, exit code 1, a reason of the rule `allowlist`, `allowlist-target` or `repo-names`, the reasons a start is refused for with `repo-not-allowed`) is followed, on standard error, by one line for each other backend whose allowlist holds it: `ham: cc:hamh-e2e-demo is on the allowlist of backend spare; start the run there with --backend spare`. Standard output and the exit code stay as they are.
- Nothing places a run by load: `ham` never starts a run on another backend because the first one is slow, signed out or failing. The backend of a start is the one you name, the one that holds the run it follows, the one whose allowlist holds its repository, or `default_backend`. A start that is sent again after a lost answer goes to the same backend with the same key.
- When one backend cannot take a run now, `ham` names the others on standard error, and the choice stays yours. This happens in two cases (issue 1276). The first is a start, or a `--check`, refused with `model-quota-zero`: the model's tokens-per-minute quota is 0 in that account. `ham` then reads the model list of every other backend at once, gives each 5 seconds, and prints one more line after the refusal: `ham: backend work cannot take this run now (the tokens-per-minute quota of model us.zai.glm-5.3 is 0 in its account); you can start it on spare with --backend spare. Nothing moves a run by itself.` A backend whose list shows that model's quota as 0 too, or does not offer the model, is not offered. A backend whose list could not be read gets its own line: `ham: could not tell whether backend spare can take this run: its model list was not read (<why>)`. When no other backend can take the run, the line says why for each one. The second case is `ham watch` (with or without `--once` and `--json`; the terminal dashboard shows no such line), or a start that follows its run the same way, on a run that ended blocked with `EC2 had no free capacity for the machine this --compute instances run asked for.` That prints the same line once, with the cause `EC2 had no free capacity for the machine of --compute instances`. It names every other backend and reads no model list; a backend that `ham` last saw down or needing a new login is named on a line of its own as not reachable now (`ham: backend lab is not reachable now, so it cannot take this run: <why>`) and is not offered. A follow-up (`ham continue`) or a held start (`--after`) starts where its run is, so it cannot move, and the line says so: `... a run that follows another (ham continue, --after) starts where that run is, so this one cannot move; a new start without them can go to spare with --backend spare. ...`. In every case standard output and the exit code stay what one backend prints. Nothing is written to the other backends: the only read this adds there is the model-list read of the first case, and nothing starts there until you run the command again with `--backend`. With one backend nothing more is read or printed.

**Customer content.** `--customer-content` (in the terminal app, the same word in the Options box) marks a start as carrying customer content. `ham` refuses the start unless the backend is declared safe with `customerContent = true`. The customer-content check judges the backend the run starts on, once: the one you name, the one that holds the run it follows, the one whose allowlist holds its repository, or `default_backend`. So a `--repo cc:<name>` start whose repository only `spare` holds starts on `spare` when `spare` is declared safe, whatever `default_backend` declares, and is refused with `backend spare is not declared safe for customer content; set customerContent = true in its [[backend]] table, or start on a backend that is` when `spare` is not, even when `default_backend` is declared safe. The declaration is your statement; `ham` does not check it against the data-retention mode of an account. It covers the start only.

**Reading and changing runs.** `ham runs` and the Runs screen list the runs of every backend, newest first, with a BACKEND column (and a `backend` member in `--json`). A backend that does not answer in time, is down, needs a new login, refuses your profile or answers with a server error does not hold up the others: its last good rows stay on screen and one line names it and the fix, for example `spare: sign in needed: aws sso login --profile spare`. A profile that signing in cannot fix (one your AWS config files do not define, one without credentials, or no Region for it) reads `spare: profile not usable: <the cause>; check awsProfile and region of this backend in config.toml`. A backend whose login has lapsed, or whose gateway refuses your profile (`spare: access refused: HTTP 403 ...`), is left alone by the 5-second refresh; `r` tries it again. `ham doctor` checks every backend at once and gives each 20 seconds, so one backend that does not answer costs 20 seconds and no more; an endpoint that refuses the connection is reported at once, and each backend's allowlist is listed under its own line.

Commands about one run (`watch`, `cancel`, `say`, `pull`, `clone`) go to the backend that holds the run. You type the run id as before. If `ham` has not seen the run yet, it asks every backend; it says "not found" only when every backend has answered, and it refuses a run id that two different stages hold. A run of one stage that `config.toml` names under two aliases goes to that stage through the alias that comes first in `config.toml` (issue 1302). The not-found names the backends it asked, for example `ham: HTTP 404: no run <run id> on any backend (asked work and spare) (not-found)`, with the exit code of a not-found as before. With `--json` it is also one JSON object on standard output with `code` `not-found` and `httpStatus` 404 (see the paragraph after the exit codes under "Watching a run"). `--backend <alias>` skips the asking.

`ham resume --all --dry-run` reads the runs of every backend, and each line of its plan names the backend of its run after the run id, including the runs it skips. With `--json`, each object has `backend`. A run of one stage that two aliases reach is planned once and names both, `run <run id> on work,spare: ...`, with `backend` (the first alias) and `aliases` in `--json` (issue 1302). A run that `ham` cannot place, because two different stages list it, reads `(its backend is not known)` in place of the alias, and its `backend` is null:

```text
run 01M5A00000000000000000W002 on work: would start a follow-up run, a new run billed like any run
run 01M5A00000000000000000S002 on spare: would start a follow-up run, a new run billed like any run
run 01M5A00000000000000000S001 on spare: skipped: nothing was delivered to continue from
```

**One stage under two aliases.** Two `[[backend]]` tables may reach one stage through two different addresses, for example `work` and `spare`. `ham` tells such a pair from two stages by the runs their lists name: they list a run in common, and neither lists an older run that the other lacks. When a list was read only in part (its newest page), only the runs from the oldest run of that page on are compared, so a run started between the two reads changes nothing. `ham runs` then lists each run of that stage once and names both aliases in its second field, in the order of `config.toml`, and with `--json` the run has `backend` (the first alias) and `aliases` (every alias), as the runway entry of that stage has (issue 1302). The Runs screen of the terminal app lists such a run once too, with `work,spare` in its BACKEND column, and so does the open box (`Ctrl-O`):

```text
01K6A0000000000000000000S7  work,spare  active (green)  s3-only  2026-11-04T10:00:09Z
01K6A0000000000000000000W5  other  active (green)  s3-only  2026-11-04T09:30:00Z
```

Runs of two different stages list as before, one row each with its own backend. A run id that two different stages list (each also lists an older run the other does not) reads `?` in place of the alias, on a row for each stage, and a command about it is refused until you name the backend with `--backend`. Two aliases of a stage that holds no run yet cannot be told apart and list nothing twice. Two tables with the same address are refused: `the backends work and spare have the same apiEndpoint; give each backend its own address`.

**Decisions and the runway.** `ham decisions` lists the open decisions of every backend, each with ` on <alias>` after its run id (`backend` in `--json`), and names each backend it could not read on standard error, exiting 1 then (see [Read the open decisions](#read-the-open-decisions)). `ham runs` prints one runway line for each deployment whose run list it read, and asks for more work once for each deployment whose own runway is below `run.runway_ask_hours`, naming that backend; one stage named under two aliases is one line and one ask naming both, `runway work, spare: ...` (see [The runway of your queue](#the-runway-of-your-queue)).

**Versions.** Each stage reports its version. When two stages report different versions, the tag at the top reads `backend mixed`. A stage older than this `ham` supports (before 5.00), one that reports no version at all, or one of a newer major version is read-only: `ham` reads from it, including the download of a finished zip with `ham pull` or `ham clone`, and refuses to change anything there until you update `ham` or the stage. `ham update` updates every backend in turn, then `ham` (see [Update several backends](#update-several-backends) under "Update with ham update").

**Search.** Search covers every backend. The open box (`Ctrl-O`, `/open`) asks the search of every stage at once and lists the hits newest run first; each row ends with the alias of its backend, as the BACKEND column does. A backend that does not answer within 15 seconds, or fails, gets one line in the box, for example `spare: not searched: network: connection refused`, and the other backends' hits stay. When the search of a backend stops at its time limit, one line names that backend. `Enter` on a hit opens the run on the backend that holds it. The filter of the Runs screen (`/`) narrows the rows of every backend that the list holds, so it asks no backend anything.

**What is not merged.** A tag edit covers the runs of one backend at a time. `ham` keeps the list of which run is where in memory only; it writes no cache file.

**Watching with several backends.** `ham watch` without a run id follows the newest run of every backend, the run `ham runs` shows first (probe runs left out). Before the follow, one line on standard error names it and its backend, for example `ham: watching <runId>, the newest run, on backend work`, then one line for each backend that did not answer, worded as `ham runs` words it and ending `a newer run may be there`. It fails only when no backend answered. `ham watch --session <name>` is one watch over every backend (see "Watching a session's runs"). `--backend <alias>` watches that backend alone, with the output of a client of one backend.

**Sessions.** Ownership of a run is the exact AWS identity that started it, including the session name of an assumed role. To keep your earlier runs visible after each login, give an assumed-role profile a fixed `role_session_name`, and share one `sso_session` between the profiles of one person.

## The terminal app

The TUI is the full-screen terminal interface.
You start, watch and collect a run from one screen.

Open it with no arguments:

```bash
ham
```

The TUI opens when stdout and stdin are both terminals.
Otherwise, this command prints the usage line and exits 2.

There are seven screens:

- **Runs** lists your runs.
- **New run** is the composer. It starts a run.
- **Dashboard** shows one run.
- **Artifacts** lists one run's files.
- **Models** lists models Cline may continue on. Press `m` while a "Cline needs you" question is open.
- **Reply** lets you type an answer message. It opens with `p` or `s`. It also opens when you pick a model.
- **Settings** shows config.toml's settings and changes them.
  It opens with `s` on Runs or with `/settings`.

Ctrl-C clears the text box that has the keyboard when it holds text.
The app stays open.
When that box is empty, Ctrl-C requests a quit.
Ctrl-C also requests a quit when the screen has no text box.

Unsent text changes how quitting works.
This includes Prompt and Base ref, both text boxes.
It also includes a changed Repository in New run.
It includes an answer you are typing.

With unsent text, the first quit request only shows this line:

> unsent text is lost when ham ends: press Ctrl-C or q again to quit

That request can be Ctrl-C or q.
Press Ctrl-C or q again to quit.
Any other key between those requests starts the warning over.

### The version tag

ham is the terminal app. Its backend is the stage ham talks to.
Every screen shows the tag at the first row's right end. The screen title stays at the left, after the mascot's head when the terminal is tall enough for it (see "The mascot").
The tag reads `ham vN.NN | backend vN.NN`, for example `ham v5.NN | backend v5.NN`.
The first number comes from `VERSION` at the repository root. It has the form N.NN: a major number and a two-digit counter.
The backend sends its number in `x-hamh-backend-version`, the version header. Every answer includes this header, including error answers.
ham reads the header from each signed call. The tag updates after a redeploy without restarting ham.
`backend v?.??` means no answer yet, or an answer without a valid version. Its fixed width keeps the tag from moving. A refusal or throttle by the API gateway (403, 429 or a 5xx error) leaves the last known backend version in place.

The backend half is bold yellow when versions differ or remain unknown.
Matching versions make the whole tag dim. Bold still shows on terminals with no colour.

The widths below hold while no update notice shows. A notice takes room on the same row, and the tag then shortens earlier (see "The update notice").
At 62 columns or more, `ham vN.NN | backend vN.NN` uses 25 characters.
From 54 to 61 columns, the tag reads `h vN.NN | b vN.NN`.
From 9 to 53 columns, it reads `N.NN|N.NN`. Below 9 columns, no tag appears.
A two-digit major number adds two characters to each form. The column limits move by about two columns.
A title that would run into the tag ends in an ellipsis one cell before the gap. The tag is never hidden.
On the run screen the header shortens first. It gives up the age of the last read, the cost, the tokens, the elapsed time and the model, in that order, before it is cut. At 80 columns the header reads `ham · Run <runId> · <state>`; the model is in the status card below.

Run `ham --version` or `ham -V` with no other arguments. `ham --version` prints `ham vN.NN` and exits 0, and `ham -V` does the same.
These commands read no config file or credential. They make no network calls.

`ham doctor` puts `versions`, the version check, after `api`.
Matching versions produce `PASS versions ham vN.NN | backend vN.NN`.
Different versions produce a WARN: `backend older than this ham` or `backend newer than this ham`. A missing version produces a WARN saying the backend reports no version.
`backend older than this ham` after an update means the backend has not taken the release yet: look again in a minute, or run `ham update`, which writes the label of a release that deployed no file of the stage and deploys one that did.
A WARN never changes the exit code. In `--json`, the check name is `versions`.

### The update notice

The terminal app looks for a newer release by itself.
When the update source holds a release that `ham update` can install, a notice shows on the first row of every screen, left of the version tag.
It reads `vN.NN available`, for example `v5.NN available`.
It is bold and reversed.
On a narrow row the tag and the notice take shorter forms, and the notice then reads `update`.
On a row with too little room, the tag shows alone.
The screen's title keeps its place at the left.

The notice only tells you that a newer release exists.
To update, quit ham and run `ham update` in a shell (see "Update with ham update").

**A click opens the repository's page.** With the mouse on, a click on the notice opens the web page of the update source, and the app stays open.
The click acts when the button comes up on the notice after it went down on it.
If `update_source` starts with `https://`, ham uses that address without a trailing `.git` or slash.
The default source opens the public repository's page.
ham opens the page with `open` on macOS, `xdg-open` on Linux, or the program that `HAMH_OPEN_COMMAND` names.
The screen then says `Opened <address>. To update, quit ham and run ham update.`
Any other source, such as a `file:///` mirror, opens nothing.
The screen then says `vN.NN is available. To update, quit ham and run ham update.`
If the link opener fails, the screen shows the usual link error and adds `To update, quit ham and run ham update.`
With the mouse off, the notice still shows and nothing can be clicked.

**When the notice shows.** ham compares the newest release of the update source with your ham and with the backend.
The notice shows when `ham update` would update the backend, ham or both.
A backend that is older or newer than your ham raises no notice by itself.
The bold yellow half of the version tag shows that difference.
A backend version that arrives or changes while the app is open counts at once, without another look.
With several backends ham compares the oldest version the backends reported, not the word `mixed` of the version tag, so the notice shows while `ham update` has a stage to update; a backend that reported no version yet is left out.

**When no notice can show.** ham finds a release by reading a tag `v<VERSION>` on the update source.
A mirror without version tags never raises the notice.
In the cases below ham does not look at all and starts no git:

- `update_source` is `off` or is neither an `https://` URL nor a `file:///` path.
- The notice is turned off (see "Turn the notice off" below).
- ham does not run from a folder named `bin`, for example a build folder.
  `ham update` could not install there.
- No `git` is on your PATH.
- On a Mac, the only `git` is the system's own and the developer tools are not installed.
  Starting it there would open the system's install dialog.

`ham update` still runs in each of these cases and says what stops it.

**When ham looks.** It looks when the terminal app starts and again a day later if the app is still open.
After a look that failed, it looks again an hour later.
It looks at once after you change the update source or the notice's setting on the Settings screen.
The look runs in the background: no key press and no screen waits for it.
A look that fails or takes too long changes nothing on the screen.
After such a look, a notice that already shows stays, and no new notice appears.
A look that finds no release shows no notice.
If `config.toml` cannot be read when a look is due, ham starts no git.
ham counts the look as failed.
This can happen while an editor saves the file.
It can also happen after a save leaves an error in the file.
ham keeps what the last look found and tries again an hour later.
Until then, a notice that already shows stays.
After you repair the file, a notice that is due appears within an hour without a restart.
A plain command (`ham runs`, `ham pull`, `ham doctor`, a script) never looks.

**What the look is and what it sends.** The look is the first call the terminal app makes without a command of yours.
It is one git call that asks the update source for the names of its branches and tags.
ham reads the version tags from the answer.
ham writes no file for the look and sends nothing of its own.
The public repository is the default source.
It gets no ham or user data from the app.
As with any git request, git sends its own version and the host sees your network address.
For a `file:///` source nothing leaves your machine.
git reads your proxy and certificate variables, as for every git call.
It does not read the git configuration of the folder you stand in.
It starts no program and opens no dialog to ask for a login.
If the source asks for a login, git uses the one in `~/.netrc` for that host, as with `ham update`.
The public repository asks for none.
On a Mac, the system's `git` keeps its own small cache file in the system temp folder, as for every git call.
When you click, ham only hands the page's address to the program that opens links.

**Turn the notice off.** The look is on by default.
Any one of these turns off both the look and the notice:

- Turn off the notice setting in `config.toml` or in the "Update notice" row on the Settings screen.
- Set the environment switch that disables the notice.
  It overrides the file.
- Run `ham config set update_source off`, which turns `ham update` off too.

The table under "The settings, key by key" names the key and the variable.

**If someone else runs your stage.** `ham update` uses your AWS identity, so it cannot update a stage that another person runs.
Ask that person to update the stage.
Update your own ham the way you installed it (see "Client only").
The notice still shows because ham cannot tell who may deploy the stage.
You can turn it off as above.

### The terminal and the mouse

When ham opens, it asks the terminal for four things:

- The alternate screen: the terminal's full-screen mode.
- Bracketed paste: paste arrives as one text block.
- Focus reports: the window gains or loses focus.
- Mouse reports: clicks and drags sent to ham.

Pasted text does not arrive as separate key presses.

ham restores all four settings when it ends.
This happens after q or Ctrl-C.
It also happens after SIGTERM, SIGINT, or SIGHUP.
It happens after a panic, a crash.

A program killed with SIGKILL cannot restore these settings.
The shell then prints stray characters when you click.
The command `reset` fixes the terminal.
The next `ham` you start in the same window also repairs it.
Before it turns on its own settings, it turns off the mouse, focus and paste settings that a killed `ham` left on.
It does not touch the alternate screen, the colours or the cursor.

After SIGTERM, ham prints "ham: terminal: ended by SIGTERM".
It prints this after restoring the terminal.
The message uses SIGINT or SIGHUP for those signals.
For these three signals, ham exits with a non-zero code.

Mouse reports are on by default.
While they are on, the terminal does not select text.
Hold one of these keys to select text with the mouse:

- Fn in Terminal.app.
- Option in iTerm2.
- Shift in most other terminals.

The first screen of a session that asks for the mouse says so in one line, for your terminal:
"mouse is on: hold Option to select text with the terminal · /mouse off".
The first key you press or click you make takes the line away.
Nothing is stored, so it comes back the next time you start ham.

Type `/mouse off` in the message box of a run to turn the mouse reports off for this session, and `/mouse on` to turn them back on.
`/mouse` alone says which it is now.
The command does not change the config file; `mouse = false` there turns the reports off for good.
If `HAMH_NO_MOUSE` is set, `/mouse on` says the mouse stays off until you start ham without it.

Terminals that send mouse reports no longer turn the wheel into arrow keys, so ham does it.
Each notch moves the Runs list by the lines of a notch (3 by default, more for a quick run of notches), the Artifacts list by one row, and scrolls the dashboard by three lines.
The wheel does nothing on the New run screen and the typing screen.

Clicks work where a key does the same:

| Click on | What it does |
| --- | --- |
| A text box of New run | Moves the focus to it; the next character you type goes there. |
| A model in New run | Picks that model. |
| The `[ Submit ]` line of New run | A click starts the run, like Ctrl-S. Only the words respond to clicks. The blank space to their right does nothing. With no prompt, it says `a prompt is required`. While the run starts, the line reads `submitting…`. A click then does nothing. |
| A run in Runs | Selects it. A second click on the same run within half a second opens it. |
| The message box of a run | Starts typing there, like `i`. |
| The head of a card or block that can fold | Opens or folds it, like Space. |
| A key in a key line, such as `n new run`, `a artifacts` or `Esc browse` | Presses that key. |

The keyboard does everything the mouse does, and it works the same with `mouse` off.
A click on the result panel of a command or on its preview does nothing, because they take the click themselves.
A click between a resize and the next redraw does nothing.
Dragging over the conversation selects text, drawn reversed, and letting go copies exactly that text.
A paragraph that wrapped at the width copies as it was written, and a word cut at the width copies without a space.
Dragging past the top or bottom edge of the conversation scrolls it, so a selection can reach rows that are off the screen.
Hold the mouse button with the pointer still above or below the conversation, and the conversation keeps scrolling by 3 lines every 60 milliseconds.
It scrolls toward older rows above the conversation and toward newer rows below it.
The selection follows the scrolling, so every row it passes is selected.
Letting go copies from the row where the selection began to the first or last row shown.
The scrolling stops when you let go, press a key, resize the window or move the pointer back over the conversation.
Moving the pointer out again starts it again, and so does moving the pointer after a key.
A new click, a resize that changes the rows, or a change to the selected rows drops the selection.
The notice row names the path used to copy, as it does for `/copy`.
Escape sequences in what Cline wrote are removed before they are drawn, so they cannot write to your clipboard or your terminal.

`mouse` controls mouse reports in config.toml.
It accepts `true`, `false`, or "auto" (choice based on the terminal).
The default is `true`.
Write `true` and `false` without quotes in the file.
Write "auto" with quotes.

- `ham config set mouse false` turns mouse reports off.
- `ham config get mouse` prints the value.
- `ham config unset mouse` goes back to the default.

`auto` turns mouse reports on in these terminals:

- iTerm2
- ghostty
- WezTerm
- The VS Code terminal

It also enables them when the program name is unset.
Then TERM must start with xterm or contain kitty.
`auto` turns mouse reports off in Terminal.app.
It also turns them off in every other terminal.

The environment variable `HAMH_NO_MOUSE=1` turns mouse reports off.
It also accepts `true`, `yes`, or `on`.
This environment variable wins over the config file.

Focus reports have no switch.
Bracketed paste has no switch.

### Repainting the screen

ham writes only cells that changed since the last frame.

Switching to another app and back can lose parts of the screen.
Those cells stay blank until ham writes them again.
For example, the message box can lose its top or bottom border.

ham repaints the whole screen in three cases:

1. The terminal reports that the window has focus again: `ESC [ I`.
2. You press Ctrl-L.
3. ham continues after being stopped: `SIGCONT`.

Ctrl-L works on the Runs list, New run, and the run screen.
It works in both typing and browse modes.
The shell stopping ham and continuing it is one example of `SIGCONT`.

A repaint clears the screen.
It then writes every cell again.
It does not change what the screen shows.

Losing focus does not cause a repaint.
Other keys do not cause a repaint.
The one-second timer redraws only cells that changed.

#### When to press Ctrl-L

Some terminals do not report focus.
They never tell ham that the window came back.
macOS Terminal.app may not report focus.
In terminals that do not report focus, press Ctrl-L when part of the screen looks wrong.

Inside tmux, focus reports need the option focus-events on.
Use `set -g focus-events on` to turn it on, then detach and attach the client again.

The key line at the bottom does not list Ctrl-L.
In a prepared follow-up message box, Ctrl-L still adds Cline's last message.
It also repaints the screen.

Outside a prepared follow-up, Ctrl-L repaints the screen.
The notice reads:

> repainted the screen · Ctrl-L adds Cline's last message to a follow-up draft: press Enter on a finished run first

#### Repaint size

Repaint sizes:

- A finished run screen costs 1,289 bytes at 100 columns by 30 rows.
- At 200 by 60, that screen costs 1,908 bytes.
- A full screen at 200 by 60 costs at most 32,808 bytes.

The full screen measurement has text in every cell.
It has a style change every 8 cells.

An unchanged frame costs about 30 bytes.

### Pasting text

ham asks the terminal for bracketed paste.
This makes pasted text arrive as one block.
The block never acts as key presses.

In New run, paste fills the Prompt, Repository and Base ref boxes.
You can also paste into the typing screen of an answer.
These text boxes receive the whole paste.
The Prompt and answer typing screen keep line breaks.
The Repository and Base ref boxes drop line breaks and spaces.

ham cleans pasted text:
- Carriage returns and CRLF become line breaks.
- Each tab becomes four spaces.
- Escape sequences and other control characters are removed.

The Runs screen, dashboard and Artifacts screen have no text box.
Pasting on these screens does nothing.
This line appears:

```text
paste ignored: this screen has no text box
```

The Target, Model and Submit fields of New run also ignore paste.
This line appears:

```text
paste ignored: this field takes keys; paste into the Prompt, Repository or Base ref box
```

A paste is never read as keys.
Pasting `cc` does not cancel a run, and pasting `q` does not quit ham.
Typed letters still work as keys.

Terminals without bracketed paste support still send pastes as key presses.
ham takes keys that come very close together as a burst of pasted text, the first key included.
Inside a burst, Enter sends no message and answers no question.
On the Model field of the New run screen it still confirms the model on screen, which writes nothing.
Inside a burst, `y` agrees to nothing.
The tag explorer's question about removing a tag stays on the screen, whatever the burst holds.
The question about provider data sharing stays too, unless the burst holds an `n` or an Esc: a pasted `n` or Esc declines it.
Inside a burst, `u` and `e` on a row of the Settings screen and `d` on the Model field of the New run screen do nothing.
Inside a burst, Enter and `s` on the prompt help panel start no run, and neither does Enter while the helper is asked.
Inside a burst, Esc and Ctrl-C do nothing on the prompt help panel or while the helper is asked.
They go back to the form only when you type them.
Ctrl-S on the New run screen or on the typing screen of an answer, and Enter on the Submit field, do nothing as the first key of a burst.
Later in a burst, those keys still start the run or send the answer.
The hotkeys of browse mode still act when they come in a burst: `q` can quit ham, and `f` twice can finish a run.

### Editing text

These keys work in every text box.
This includes the Prompt, Repository, Base ref and Options boxes.
These boxes are in New run.
The run's message box uses these keys too.

Hold Shift with an arrow key, Home or End to select text.
Moving without Shift ends the selection.
Backspace or Delete removes the selected text.

Ctrl-Z goes back one edit.
You can undo up to 50 edits.
Alt-Z goes forward again after an undo.
Some editors use Ctrl-U for undo.
This app uses Ctrl-Z.

Long lines wrap at word boundaries in the Prompt and message box.
A word longer than the box splits at its edge.
Each wrapped line starts with the space that ended the row above.
The Repository, Base ref and Options boxes each hold one line.
These boxes scroll sideways.

Some keys belong to the app and never edit text.
Ctrl-U and Ctrl-R do nothing.

In the message box, Alt plus a dashboard hotkey acts like Esc then the letter.
The exceptions are b, d, f, h, n, p and v.
With Alt, these letters are the editor's word keys.

| Keys | Action |
| --- | --- |
| Arrow keys, Home, End | Move the cursor. |
| Alt-F | Move to the start of the next word. |
| Alt-B | Move to the start of the word before. |
| Ctrl-A | Move to the start of the line. |
| Ctrl-E | Move to the end of the line. |
| Shift with an arrow key, Home or End | Select text. |
| Backspace, Delete | Delete one character, or remove the selected text. |
| Ctrl-W | Delete the word before the cursor. |
| Alt-D | Delete the word after the cursor. |
| Ctrl-K | Delete from the cursor to the end of the line. |
| Ctrl-Y | Put back the text last deleted by Ctrl-W, Alt-D or Ctrl-K. |
| Ctrl-Z | Go back one edit, up to 50 edits. |
| Alt-Z | Go forward again after an undo. |
| Enter, Tab, Esc, function keys, Ctrl-J, Ctrl-C, Ctrl-S, Ctrl-G | Belong to the app and never edit text. |
| Ctrl-U, Ctrl-R | Do nothing. |

### Runs

Runs lists your runs, newest first.
A one-character gutter at the left of each row marks the runs that need attention:

| Gutter | Meaning |
| --- | --- |
| `>` | The run is active and nothing waits for you. |
| `!` | Cline waits for an answer (bold). |
| `x` | The run ended early or the harness blocked it (red). |
| `=` | The run is paused: it used its total time and delivered its work (yellow). |
| `~` | The run is stalled: it lost its progress and delivered its work (magenta). |

| Key | What it does |
| --- | --- |
| `n` | Open New run |
| `/` | Open the filter line at the bottom |
| `p` | Show only the runs of the selected run's repository; press again to show all. The key line names what a press does (see below) |
| `r` | Read every page of the list again. The newest runs are refreshed first, the older ones when the read has ended |
| `R` | Resume every paused and stalled run of the list: one question names the count, Enter or `R` again starts them. It waits for the whole list (see below) |
| `s` | Opens the Settings screen. |
| `t` | Opens the tag explorer: the tags of the runs the list holds, with the number of runs that hold each. |
| Up/Down or `k`/`j` | Select a run (only among the runs shown) |
| PageUp/PageDown | Move the selection up or down by a screen less one row |
| Home or `g`, End or `G` | Select the first run, the last run |
| Enter | Open the selected run |
| Esc | Clear the filter, the repository limit and the picked tags |
| `q` | Quit |

The help line reads, on a screen 80 columns wide with a run in a repository selected:

> n new run · Enter open · ↑↓ · / find · t tags · p this repo · r refresh · q quit

From 91 columns wide, `s settings` joins the line before `r refresh`.
While a filter or a picked tag narrows the list, the help line reads (here with the repository limit on):

> Enter open · ↑↓ · / edit · Esc clears · t tags · p all runs · r refresh · q quit

The words of the `p` key say what a press does, and they change with the selected run and with the width.
The line uses the longest wording that leaves `q quit` on the screen.
With the limit off and a run in a repository selected, the key reads `p only cc:calc` when there is room, then `p this repo`, then `p repo`.
A repository name longer than 24 characters ends with an ellipsis.
A run with no repository belongs to `s3-only`, and the key reads `p only s3-only` or `p s3-only`.
With the limit on, the key reads `p show all runs`, then `p all runs`, then `p all`, because the next press lifts the limit.
A mouse click on the words presses `p`.

The table shows as many runs as fit the screen.
When you have more, it scrolls with the selection, so the run marked with `▶` is always in view.
The mouse wheel moves the selection too: each notch moves it by the lines of a notch (3 by default, more for a quick run of notches).

#### Run names

Every run has a name of 5 to 7 words.
A small model writes it from your prompt a few seconds after the run starts.
You do not choose that model; see [The model that names runs](#the-model-that-names-runs).

Until the model's name arrives, you see a seed name instead.
A seed name is a short label cut from the start of your prompt, or from your task when the first 2,000 characters of the prompt hold exactly one line that starts with `Task:`: `Task: Fix the login bug` gives the seed `Fix the login bug`.
A seed is never stored, so older runs, started before names existed, always show one, and ham never asks the model to name them.
A prompt of fewer than 4 words keeps its seed name; `fix the bug` makes no model call.
A failed model call, or a reply that fails the service's checks, keeps the seed name too.
An operator can switch the model off for a stage; every run on that stage then keeps its seed name.

The Runs table draws a name that the model wrote in plain text and a seed in dim text.
A stage older than this feature sends no names; the table then shows the first line of the prompt, in dim text.
A run with neither shows a dim `-`.

A name is display text.
It does not change what a run does or its outcome label.
The zip, the branch and the clone folder keep the names made from the run id.
A name is at most 64 columns wide.
A name in Chinese, Japanese or Thai counts 8 to 20 characters instead of 5 to 7 words.
A short prompt can get a shorter name.
When the model answers with 8 to 10 words, the service cuts the name to 7 words or fewer.

RUN, STATUS and NAME show from 60 columns, CREATED joins at 99 columns, TARGET at 124 columns and PHASE at 137 columns.

Below 60 columns the table shows only the gutter, RUN and STATUS.
On screen the order is gutter, RUN, STATUS, NAME, TARGET, PHASE, CREATED, and NAME takes the width the other columns leave.
A column that a narrow screen hides is not lost: the note line under the table shows it for the selected run, as `· target <target> · phase <phase> · created <createdAt>`.
In the Runs list, a run that is `complete` or `cleared` shows a dash (`-`) under PHASE and has no `phase` part in the note line.
A run that is `active`, `paused`, `blocked`, `usage_limited` or `budget_limited` shows its phase.
For a blocked run, the phase shows where it stopped: `green` means the Cline session, and `delivering` means the packaging.
`ham runs`, `ham watch` and `ham pull` print a run that delivered as `delivered`: a finished run as `complete (delivered)`, and a run that stopped and delivered what it had as `paused (delivered)` or `stalled (delivered)`. The service stored `delivering` and never wrote a later phase. `ham watch --json` and `ham runs --json` write `delivered` as the lines do. The screens of the terminal app show a paused or stalled run with the stored `delivering`, and its status block names the pull request or the zip. A run the model provider stopped before the engine finished is the one exception: `ham runs`, the status line and the card of `ham watch` write `stalled (provider stopped it; work so far saved)`, and the terminal app writes `stalled (by provider)` on the run screen and `by provider` in its phase column. Its zip, pull request and saved copies stay. The `--json` views keep the word `delivered`: in `ham runs --json` the run's `statusReason` (`provider_error: ...`) says why the run stopped, and the lines of `ham watch --json` carry the outcome `stopped_provider_error` and the same `statusReason` in their `run` object. `ham watch --once --json` and the last line of a follow carry `statusReason` for every run whose service stored one; the lines before it carry it from the first read that shows a stalled run in its delivery. A run whose last session sent no record of the files it saved at its end (issue 1286) is a second exception: it ends `stalled` with the reason code `no_end_record`, and `ham runs`, the status line and the card of `ham watch` write `stalled (no end record; work so far in the zip and ham pull --snapshot)`, while the terminal app writes `stalled (no record)` on the run screen and `no record` in its phase column. What it delivered is its last saved copy: the zip holds it and `ham pull <runId> --snapshot` downloads it. When the session's error said that no space was left on its disk, the brackets of the label `Cline stopped: the harness ended the run (…)` hold `the session sent no record of the files it saved at its end, and its error says the session's disk was full`, and for a microVM run the detail adds that `--compute instances` has a larger disk. The `--json` views follow the rule above: `status` is `stalled`, the phase word stays `delivered`, and `statusReason` (`no_end_record: ...`) names the code.
For an active run, `ham runs` adds what the service says about the run's session after the phase. It shows `cancel recorded` when your cancel is recorded. Otherwise it shows `session silent since <time>` when two of the session's heartbeats in a row are missing, and half a minute more has passed; the time is the session's last heartbeat. A run that is delivering, a run that waits for your answer and a session that has not sent its first heartbeat are not called silent. `ham runs --json` carries the two facts as `cancelRequestedAt` and `sessionSilentSince`. The Runs screen says the same words for the selected run in the note under the table, also on the first screen of a session, before you press a key: the line on selecting text with the mouse then follows them.
A run without a session that answers never looks like a healthy run. `ham runs --json` carries `sessionGap` for such a run: `gap` is `cancelling` or `silent`, `words` are the words the line prints after the phase, and `session` is the number of the run's session when the service sent it. A run whose session answers, and every run that has ended, has no `sessionGap` member. In the Runs screen the STATUS cell of such a run shows `cancelling` or `session silent` in yellow in place of `active`. The list reads none of the runs' events, so two gaps show only where the run's events are read: a run whose session the service called lost, while the next session has not started, and a session that was asked to end. The run screen shows them beside the status (`waiting for session <n>`, `session asked to end`). The Runs screen shows them for the run you watched last, while what it read of that run is less than two and a half minutes old: the STATUS cell says `session lost` or `session ending` in yellow, and the note under the table says the whole words. `ham runs` prints neither of these two.
`ham runs --json` also carries `engine`, the engine of a run that is not on Cline. A run on Cline has no `engine` member. It carries `baseRef`, the branch a run started from, when the start named one with `--base`; a run that started from the repository's default branch has no `baseRef` member. It carries `baseSha`, the commit the run started from, for every run whose first session started, also a run whose pull request targets `main`; a run that never started a session, or one that started before the stage recorded the commit, has no `baseSha` member. It carries `requiredBaseSha`, the commit `--base <branch>@<commit>` required the branch tip to be (the section Start from a reviewed commit); a run whose start pinned no commit has no `requiredBaseSha` member. The lines of `ham runs` and the rows of the Runs screen show no engine.
A name that is too wide for its cell ends with an ellipsis (…).
Wide characters such as Japanese are counted by their width on screen and are never split.

The words you type in the filter (`/`) are also looked for in the name.
Ctrl-O (open anything) shows and finds runs by name.
`ham runs` prints the name after the creation time; see [Watching a run](#watching-a-run).

#### Tags

A tag is text in the form `kind:value`.
The kind is `project`, `topic` or `tech`.
The value uses lowercase English letters, digits and single hyphens joining words.
Examples are `project:billing-export`, `topic:csv-export` and `tech:aws-lambda`.
A tag is display and search text.
It never reaches a zip name, a branch, a clone folder, an S3 key or a pull request title.
It never changes what a run does or its outcome label.

A run shows up to 19 tags at once.
Tags come from four sources, applied in this order.

First comes the derived project, the repository's project tag.
A repository run shows `project:<repository>` at once.
For example, `cc:calc` gives `project:calc`.
ham and the service work it out whenever you read the run.
They store it nowhere.
An `s3-only` run has no repository.
It has no derived project until you type one.

Next come the tags you added.
You add them with `/tag` or in the tag explorer, or from a shell with `ham tag <runId> <tag>...`.
See [The tag explorer](#the-tag-explorer), [Typing /tag](#typing-tag) and [ham tag](#ham-tag).
You can also give a run its tags when you start it, with `--tag kind:value`; see [Tags at start](#tags-at-start).

Then come tags from the small model, which also names runs.
It writes up to 3 `topic:` tags and 3 `tech:` tags.
The service stores these tags once on the run.
The model never writes a `project:` tag.
The service drops any such tag that appears.
A topic describes what your request is about.
A tech names a language, framework, cloud service or library.
Your request must name that tech or clearly need it.

Last, every tag you removed is taken out.
A removal wins over all other sources.
A tag you remove stays removed.
Neither the model nor later reads can bring the tag back.
Removing the derived project works the same way.
Only adding the tag again clears its removal.

The model writes at most 6 tags for a run, you can add at most 12 to a run, and a run keeps at most 32 removals.
Adding or removing a tag past these limits gets refused with a message.
Nothing older is dropped to make room.

The same step makes tags and names the run.
This happens a few seconds after the run starts.
The run does not wait for tags.
A prompt with fewer than 4 words makes no model call.
Such a run keeps only its derived project.
For Chinese, Japanese and Thai, the short prompt limit counts characters.
Fewer than 8 characters make no call.

A failed model call leaves the run without model tags.
A reply that fails the service's checks has the same effect.
So does an old service that has no tags.
So does a stage where an operator switched tags off.
Nothing else changes in these cases.
Runs started before tags existed have no model tags.
They show only their derived project.

The model sees the same prompt excerpt used for the name.
It sees at most the first 2,000 and the last 1,000 characters of the prompt, with known credential shapes hidden.
See [The model that names runs](#the-model-that-names-runs).

A tag never holds verified, tested, gated or evaluated as its whole value or any hyphen-separated part; `topic:unit-tests` is fine, while `topic:tested` is refused.
A tag is never a status word such as done, failed, running or blocked.
The model avoids whole tags such as code, testing, app or bugfix.
You may type those generic tags yourself.

On the Runs screen, you see the selected run's tags below the table.
They appear in the note line after the run count.
They come before the columns that a narrow screen hides.
On the run screen, tags appear in the name row under the header.
See [Dashboard](#dashboard).
In `ham runs`, tags appear in square brackets after the name.
With the option `--json`, `ham runs` adds the member `tags`.
See [Watching a run](#watching-a-run).
A word you type in the Runs filter also matches tags.
The open box (Ctrl-O) finds runs by their tags too.
You can also see them in the tag explorer.

You make a follow-up run with `ham continue`.
You can also type in the screen of a finished run.
The follow-up starts with the tags you added to the run it continues and with your removals on that run.
The parent's model tags follow the follow-up's own model tags.
Together, these model tags total up to 6.
The limit of 3 `topic:` and 3 `tech:` tags holds for the model's own tags, so with its parent's tags a follow-up can show more than 3 of one kind.
The tags a follow-up carries from its parent are shown as its parent's: `ham runs` prints them after the run's own as `from parent [topic:a tech:b]`, `ham runs --json` names them in `tagsFromParent` beside the whole list in `tags`, and the note line under the Runs table shows them after the run's own as `· from parent topic:a`. The name row of the run screen shows them after the run's own as `· from parent topic:a`.
A follow-up that an earlier release of the service tagged shows them among its own.
A follow-up never gets back a tag you removed.
A follow-up prompt with fewer than 4 words makes no model call.
That follow-up gets its parent's tags.
The service copies tags when the follow-up starts.
If you edit the follow-up's tags first, your edit stands.

Tags belong to the sign-in identity that started the run, like the Runs list.
A different identity does not see them.

#### Tags at start

`--tag kind:value` gives a run a tag from its start.
You can repeat it:

```bash
ham "Add a CSV export of the invoices" --s3-only --direct --tag topic:csv-export --tag tech:rust
```

The tags you give this way are tags you added, as if you had typed them with `/tag` once the run started.
The service stores them before the run starts, so the Runs list, `ham runs`, `ham runs --json` and the Runs filter show them from the first second.
You remove one later with `/tag -kind:value` or in the tag explorer.

The rules of `/tag` apply.
ham writes a tag in its normal form: `Tech:AWS Lambda` becomes `tech:aws-lambda`, and a word without a kind is a topic.
A tag given twice counts once.
A run takes at most 12 tags that you added.
A tag that breaks a rule stops the start before anything is sent.
ham prints the rule, for example `usage: --tag: the kind of a tag is project, topic or tech (label:billing)`, and exits with code 2.
A tag that looks like a key, token or password is refused without being printed back.
The service checks the tags again with the same rules before it stores anything.

`--tag` works with `ham continue <runId>`, with a held start (`--start-at`, `--after`) and with `--check`.
A follow-up starts with the tags you added to the run it continues and your removals on it, then the tags of its `--tag`.
A tag of `--tag` that you had removed from that run is shown again on the follow-up.
`--check` checks the tags with the rest of the start and starts nothing.
A retry or a resume keeps the tags as the run it starts again holds them: a tag you removed from that run stays removed, and a run that already holds the most tags (12) can still be retried or resumed.
A stage that predates tags at start refuses a start with `--tag`, and nothing starts.
ham says so in one sentence and exits with code 1: `this stage predates tags at start, so it cannot start a run with --tag; start the run without --tag and add the tags afterwards with ham tag <runId> <tag>... (or /tag in the terminal app), or update the stage (run ham update; ask the person who runs the stage if that is not you)`.
With several backends the sentence names the backend and the version it reported, and says that `ham update` updates every backend.
ham sends the start once and never again without the tags, so no run starts without the tags you asked for.
Start the run without `--tag` and add the tags with `ham tag <runId> <tag>...` from a shell or `/tag` in the terminal app (see [ham tag](#ham-tag)), or update the stage with `ham update`.
The New run screen does not take `--tag` yet.
A start line with `--tag` typed in the chat box is refused with a sentence that names the shell and `/tag`; it does not open the New run screen, which would drop the tags.

#### ham tag

`ham tag <runId> <tag>...` adds and removes the tags you added to one run from a shell, so a script or a coordinator can tag a run:

```bash
ham tag 01K6A0000000000000000000R1 topic:csv-export tech:rust
```

The words and rules are the ones of `/tag` (see [Typing /tag](#typing-tag)).
`kind:value`, `+kind:value` or a bare word adds a tag, and a bare word is a topic.
`-kind:value` removes a tag: the word `-topic:draft` after the run id removes `topic:draft`, and one line can add some tags and remove others.
ham writes each tag in its normal form, and a line holds at most 12 words.
A word that breaks a rule is refused before anything is sent: ham prints the rule as `/tag` shows it, for example `usage: ham tag: the kind of a tag is project, topic or tech`, and exits with code 2.
A tag that looks like a key, token or password is refused without being printed back.

The words go to the service as one edit, on the route `/tag` uses.
With several backends the edit goes to the backend that holds the run.
ham prints the run id and the run's tags after the edit, `tags now: <tags>`, or `no change · tags now: <tags>` when the edit changed nothing.
With `--json` it prints the result of the edit: `runId`, `status` (`ok` or `unchanged`) and `tags`.
The exit code is 0 when the service stored the edit or found nothing to change.
It is 1 when the service refused it: a rule the service checks again, a run it does not hold for you, the tags changed while the edit was sent, or a stage without the route of tag edits.
With several backends a run that none of them holds is `run not found` too, with the backends ham asked, for example `ham: tag <runId>: run not found: no run <runId> on any backend (asked work and spare)`.

#### The tag explorer

The tag explorer fills the Runs screen with an overlay.
Press `t` on the Runs screen to open it.
You see every tag held by runs in the Runs list.
Each tag shows how many runs hold it.
The explorer adds no screen or new top-level view.
It takes every key while open.
Nothing is stored on your machine.

The first row reads `ham · Tags`.
On a terminal with 31 rows or more and 72 columns or more, the title starts after the mascot's head.
The version tag stays at that row's right end.
A box follows with one of these titles:

- `tags · all 212 runs loaded at 14:05`, as an example.
- `tags · newest 100 runs only - r loads all`.
- `tags · newest 100 runs, loading the older ones`, while the older runs are still being loaded.

The box contains a table with TAG and RUNS columns.
At 100 columns wide, a LAST column also appears.
LAST shows the age of the newest run holding each tag.
Examples are 5m, 3h, 2d and 2w, for minutes, hours, days and weeks.
Picked tags stay on top.
Other tags sort first by run count, highest first.
Ties sort by newest run, then by tag text.
The table scrolls with your cursor.

Below the box, a note counts runs like the Runs summary.
With picks, it can read `12 of 212 runs match +project:billing-export · 10 tags`.
Without picks, it can read `212 runs · 41 tags · 30 have no tags`.
The last row is the key line.

| Key | What it does |
| --- | --- |
| `Up` `Down`, `k` `j` | Move your cursor one row. |
| `Space` | Pick the cursor's tag; press again to drop the pick. |
| `/` | Open the find line. |
| `Enter` | Apply the picked tags to the Runs list and close the explorer. With nothing picked, apply the tag under the cursor. |
| `d` | Remove the cursor's tag from every run the list holds, after a y/n question. |
| `r` | Read every page of the list again. |
| `Esc` | Clear the find text if there is one; otherwise close without applying. The key `t` does the same. |

A picked tag has a `+` in front.
Every find word must occur in the tag, ignoring case.
A word starting with `^` must start the tag.
For example, you can type `^topic:csv`.
Typing `project:` lists the projects.
Enter keeps the find text and closes the find line.
Esc clears the find text.

With no picks, applying uses the cursor's tag alone.
The Runs summary then reads like `12 of 212 runs match +project:billing-export`.

Removal first asks `Remove topic:csv-export from 5 runs? y/n`.
Press `y` to send the removal.
Any other key withdraws it.
Keys that come in a burst, as pasted text does on a terminal without bracketed paste, answer nothing: the question stays.

Counts cover the runs that the list holds.
The box title tells you which snapshot you have.
The full-list title gives the time the whole list was read.
The other title means only the newest 100 runs are held.
While the older runs are still being loaded, the title says so and gives the number of runs held.
If the older runs could not be loaded, up to four rows above the note line say `could not load the older runs:` with the reason, for as long as they are not loaded.
A reason that needs more than four rows ends in an ellipsis.
The Runs list refreshes every 5 seconds.
That refresh updates counts while the explorer is open.
Your cursor stays on its tag.

Picks use AND: each matching run must hold every picked tag.
The Runs list shows only those matching runs after you apply.
Picks combine with Runs filter words and the `p` repository limit.
Esc on the Runs screen clears all three together.
Counts narrow to tags on runs matching your picks.
The explorer starts with the Runs list's existing picks.

Removal stays off until every page has been read.
Until then, it says `remove needs every run loaded: press r to load them all, then d`.
While the older runs are still being loaded, it says `remove needs every run loaded: they are still loading`.
If the note names `r` and the older runs start loading, it changes to the sentence that says they are still loading.
If the load fails again, the note names `r` again.
Each sentence goes away as soon as it no longer holds.
After `y`, ham sends removals in batches of 40 runs.
It sends one batch after another.
It stops at the first failed batch.
The note then reads like `removed topic:csv-export from 5 runs`.
A partial result reads like `37 of 40 runs changed`.
It also counts runs answering not found, invalid, or conflict.
Removal puts the tag on each run's removal list.
The tag stays removed for that run.
Runs outside the held list remain unchanged.

A mouse press moves your cursor to a tag.
A second press on that tag applies it.
Each mouse wheel notch moves your cursor one row.
A click under the overlay does nothing.
Clicking the key line's `Space` help chip picks the tag.
With `mouse = false` or `HAMH_NO_MOUSE`, the keys do everything.

With no tags anywhere, the box says `No tags yet.` and tells you how to add one.
New runs get topic and tech tags a few seconds after starting.
A run on a repository shows `project:<repository>` at once.
You can add a tag on an open run with `/tag +topic:name`.
A find with no match shows `No tag matches` and your text.

An older service's row may lack a `tags` member.
That row shows only its derived project.
It counts under `have no tags`.
Without an edit route, removal answers `this stage cannot edit tags yet: it needs a newer backend (run ham update; ask the person who runs the stage if that is not you)`.

#### Finding a run

`/` opens a one-line filter at the bottom of the screen.
Every character you type is the filter's, so a `q` or an `n` is text there and not a key.
The list narrows as you type.
Every word must be found, ignoring case, in the run id, the status words (a run that waits also reads `needs input` and `needs you`, a failed run reads `failed`, an active run without a session that answers also reads the words its row's own facts give it, `session silent` or `cancelling`), the repository or `s3-only`, the first line of the run's prompt, its name, its tags and its model.
The prompt line, the name, the tags and the model come from the run index; a run that has no index item is found by the other fields.
The characters that matched are underlined.
The line under the list counts the runs, for example `2 of 6 runs match "calc"` or `no run matches "zzz" (6 runs)`.

Enter keeps the filter and gives the keys back; the help line then reads `Esc clears`.
Esc clears it.
Up and Down, Backspace and Ctrl-U (clear the line) work while the line is open.
A line that starts like a command (`/runs`) filters nothing, and Enter on it says that commands run in the message box of a run.
A selected run stays selected when the list narrows, if it is still shown; otherwise the selection stays at its place in the shorter list.
Enter on a list with no match opens nothing.

`p` limits the list to the repository of the selected run (a run with no repository belongs to `s3-only`).
The line under the list reads `4 of 300 runs in cc:calc`.
The bottom border of the table says where the selected run stands among the runs shown, at its right end: `run 12 of 769`, or `run 2 of 4` while the limit is on.
With no run shown there is no position.

The newest 100 runs are read again every 5 seconds while this screen is open, so a run that starts to wait shows its `!` without a key.
A read that is still unanswered is never followed by a second one.
A run older than the newest page changes only when you press `r`.
When a read fails, the list on screen stays and the note line says so.

A read of every page shows its newest 100 runs as soon as they arrive, and the older runs when the read has ended.
That is the read at the start, after `r` and on the way back from a run.
While the list on screen is not whole yet, the title in the table's top border reads `runs · loading older runs`.
The counts are then those of the runs on screen.
If the older runs cannot be loaded, the newest runs stay and the title reads `runs · older runs not loaded · r loads all`.
The note line then says `could not load the older runs:` with the reason.
The reason stays for as long as the older runs are not loaded: the newest 100 runs are still read again every 5 seconds, and their answer does not clear it.
A note on that line, such as the one that tells you to press `r`, keeps its place and the reason follows it on the same line.
On a narrow terminal the two wrap onto up to 4 rows.
When another read of the list fails, its words stand in front of the reason.
The title and the reason stay until you load the older runs with `r`: the reason goes when they begin to load, and a load that fails again shows its own reason.
On the first screen of a session that asks for the mouse, the note line shows the line about the mouse until your first key or click, with the reason behind it; the title still says that the older runs are not loaded.
While the list is not whole, `R` starts nothing.
It says `older runs are still loading: press R again in a moment`, or `not every run is loaded: press r, then R`.
If the note line names `r` and the older runs start loading, the note changes to the sentence that says they are still loading.
If the load fails again, the note names `r` again.
Each sentence goes away as soon as it no longer holds.
On a run's own screen, `R` then names no count.
The note `no runs yet: press n to start one` appears only after the service has answered.

#### Ticket keys

A run can carry the ticket it is for: the tracker as one lower-case word and the ticket's key, such as `jira:PROJ-123`, with `--ref` on the start line (`--ref-url <address>` adds the ticket's https address).
ham reads no tracker: the key is the text you give, and it is its own member of the run, never a tag.
Every run of a key can be found again, whatever became of it: a run that failed, a run that delivered only a zip, a run you cancelled and a run that is still working.
A follow-up you start by run id, with `ham continue <runId>` or from the terminal app, carries the ticket of the run it continues, so it is listed with that ticket too.
A follow-up that names a ticket of its own with `--ref` keeps it.

`ham runs --ref <key>` lists your runs of one ticket, oldest first.
The key is `PROJ-123`, or `jira:PROJ-123` to name the tracker too.
It must match exactly: `--ref PROJ-12` does not list a run of `PROJ-123`.
Each line is the line of `ham runs` with `ticket <tracker>:<key>` after it and, when the stage knows it, `base` and the first 12 characters of the commit the run started from.
The status, the stop reason and the outcome are on the line as `ham runs` prints them.
`--json` gives each run its `externalRef`.
The list names no delivered commit and no zip; `ham pr <runId>`, `ham pull <runId>` and `ham clone <runId>` find them for one run.
With several backends the list holds the runs of every backend; a line on standard error names each backend that did not answer or whose list could not be read, whose runs are missing from the list.

On the Runs screen, the word `ref:PROJ-123` (or `ref:jira:PROJ-123`) in the filter line shows the runs of that ticket, with the same exact match; other words narrow it further.

A start with `--ref` reads your list of runs once before it sends anything:

- When a run of the same ticket is active, the setting `run.same_ticket` decides. `warn`, the default, prints one line on standard error that names the active run, and the run starts. `refuse` starts nothing and ends with the exit code of a usage error. `allow` starts the run and says nothing. A start without `--ref` is never checked.
- With several backends, a backend that did not answer the list may hold an active run of the ticket. Under `refuse` nothing starts: the error names the backend, and the start can be tried again when it answers. Under `warn` the run starts, and the line on standard error says that the check was incomplete and names the backend; when a run of the ticket is active on a backend that answered, the line that names that run comes first. `allow` says nothing.
- When the ticket has earlier runs, the new run gets the file `earlier-runs.md` beside the files of `--attach`. It lists the newest five: run id, status, start time, target, stop reason, the commit the run started from, the commit it delivered and its final message, when the stage can give them. One line on standard error says how many earlier runs it found and names the file. The file is input for the coding agent like any attached file; it changes nothing else of the request.
- When one of your files of `--attach` is named `earlier-runs.md` already, your file keeps the name and the list of earlier runs is named `earlier-runs-2.md`. The list goes into the request after your files: when the request has no room left for it, the run starts without it, and the line on standard error says so.

`ham continue --ref <key> [<text>]` continues the newest run of the ticket that delivered (`complete`, `paused` or `stalled`), in place of a run id: the new run starts from the code that run delivered and carries the same ticket.
A review run (`ham continue <runId> --review`) carries the ticket of the run it reviews and is listed under it by `ham runs --ref <key>`, but `ham continue --ref` never continues a review run: it passes over it to the newest delivered change run, whose target it keeps. To tell a review run, it reads the record of each delivered follow-up it passes, whose stored prompt starts with the fixed review header; when such a record cannot be read, nothing starts. When the only runs of the ticket that delivered are review runs, nothing starts either, and the usage error names them.
One line on standard error names the run it continues.
When no run of the ticket delivered, nothing starts: the usage error names the key and the runs it found.
With several backends, when a backend did not answer the list, nothing starts either: its newest delivered run may be the one that is missing. The error names the backend; `ham continue <runId>` continues a run you name.
The one read of the list also serves the start: `run.same_ticket` applies, and the new run gets `earlier-runs.md`, as for any start with `--ref`.
The other options of `ham continue` apply as for `ham continue <runId>`.

A stage that predates ticket keys cannot start a run with `--ref`.
It refuses the start, and ham says so in one sentence that names `ham update`, which brings the stage up to date (ask the person who runs the stage if that is not you); nothing was started, and the start can go without `--ref`.
`ham runs --ref <key>` against such a stage lists nothing, because its runs carry no ticket.

#### Finding a run by a key in its prompt

`ham runs --q <text>` lists only your runs that the service's search finds, newest first.
The service searches the first 2,000 characters of each run's prompt, the run's name, tags, ticket, model, repository, status, outcome label and run id.
Every word of the text must be found, ignoring case; the text holds at most 8 words and 200 characters.
The rows come from every backend unless `--backend` names one: with several backends every backend is searched, each line names its backend, and a line on standard error names each backend that did not answer, whose runs are missing from the list.
The list prints no runway, so `--q` takes no `--no-runway`, and it takes no `--ref`. `--probes` also lists the runs of automated checks.

`ham runs --json` gives each run its `title`, the first line of its prompt that holds text (blanks made one space, at most 80 characters), when the run has one; a run that predates the run index has none.
To find a run again from any machine, put a key that no other prompt holds on the first line of its prompt, for example `dogfood-key-7f3a: fix the login redirect`.
`ham runs --q dogfood-key-7f3a --json` then lists that run, and a script can check its `title` before it starts a second run; a key no run holds lists none.
A key further down the prompt is found too, if it is within the first 2,000 characters, but only the first line is shown as the `title`; keep the key near the start of that line, so it stays inside the 80 characters.
Unlike `--ref`, the match is on words, not exact: `--q PROJ-12` also finds a prompt that holds `PROJ-123`.

#### The mascot

ham has a mascot called the ham mascot.
It is a small orange character with no mouth.
It has two big white eyes that look up.
It wears a dark shirt with small arms and light shorts.
The picture is an original pixel drawing with no logo or text.

The mascot's head can stand beside the name at the top left.
The terminal must have 31 rows or more.
It must also be at least 72 columns wide.
The head is 8 columns wide.
With 33 rows or more it is 5 rows tall.
It shows the character, a short flame under its legs, and a puff of grey smoke below the flame.
With 31 or 32 rows it is 3 rows tall and shows the character alone.
It appears on every screen: Runs, New run, and the run screen.
It also appears on Artifacts, the model choice, and the reply screen.
Settings and the tag explorer show it too.

With the head, the top of the screen takes five rows, or three rows at 31 and 32 rows.
The head fills columns 1 to 8 of those rows.
The screen's title starts on the first row after ten columns.
The version tag stays at the right end of the first row.
The rest of the screen starts on the sixth row, or on the fourth row at 31 and 32 rows.
Nothing else is drawn in those rows.

At 30 rows or fewer, the title stays on one row.
No mascot stands beside it.
The same applies when the terminal is under 72 columns wide.
That includes 80 by 24, 100 by 30 and 120 by 30.
The head appears as soon as the window meets both sizes.
It goes away when the window becomes smaller again.

tmux and screen take a window row for their status line.
A 31-row tmux window therefore gives ham 30 rows.
ham shows no head there.

The mascot never covers text.
The Open anything box covers the mascot while the box is open.
Ctrl-O opens that box.

The large form is 14 columns wide and 12 rows tall.
It shows the character standing on a short flame under each foot, with grey smoke below the flames, like a rocket.
It appears in the empty table on the Runs screen.
ham must first read your list and find no run.
The table must have 18 columns by 14 rows free.
A smaller table shows the head with its flame and smoke instead.
That head needs 12 columns by 7 rows free.
A table with 12 columns by 5 rows free shows the character alone.
A table smaller than that shows nothing.
The large form can appear without the head beside the name.

The large form never appears before the first list has loaded.
It never appears when you have at least one run.
It never appears when a filter matches no run.
It never appears when reading the list failed.
It never appears on any other screen.

The smoke under the flames moves a little while the large form is on the screen.
The smoke under the head beside the name moves too, on every screen, when the head has 5 rows.
The picture has three frames.
The frame changes once a second, on the timer tick that the app already has.
The head and the large form are always in the same frame.
Each change moves a few smoke pixels by one cell.
The character and the flames never change.
The plain look moves the same smoke.
The 3-row head at 31 and 32 rows has no smoke and does not move.

`ui.mascot_motion` is the setting for the smoke.
It is on unless the file says false.
`ham config set ui.mascot_motion off` shows the still picture, which is the first frame, in the head beside the name and in the empty table.
The Mascot motion row on the Settings screen also changes it, and a change applies at once.
`ui.mascot` set to off hides the mascot whatever this setting says.

The mascot has two looks.
The colour look draws half blocks in twelve colours.
The plain look draws ASCII characters with no colour.
Both looks use the same cells and the same size.
The plain look uses @ for the eyes.

NO_COLOR selects the plain look when its value is not empty.
TERM set to dumb also selects the plain look.
A locale that is not UTF-8 selects the plain look too.
ham reads the first non-empty value of LC_ALL, LC_CTYPE and LANG.
If none is set, ham treats the locale as not UTF-8.

`ui.mascot` is the mascot setting.
It has three values.

`auto` is the default.
It uses the look the environment asks for.

`ascii` uses the plain look, even in a UTF-8 terminal.
Use it when block characters appear twice as wide as other characters.

`off` hides the head beside the name.
It also hides the picture in the empty table.
Use it with a screen reader or to copy a clean screen.

`ham config set ui.mascot off` writes the setting.
The Mascot row on the Settings screen also changes it.
Each press of Enter moves from auto to ascii.
The next press moves to off, then back to auto.
A change applies at once.

`HAMH_NO_MASCOT=1` turns the mascot off whatever the file says.
The values `true`, `yes` and `on` also turn it off.
Any other value leaves the file's choice.

The README shows the still picture of the large form, with the flames and the smoke.
The picture file is `docs/images/ham-mascot.svg`.

### New run

The title reads `ham · New run · model: <name>`.
It always names the model the run will use.

Fields appear in this order:

1. Prompt
2. Target
3. Repository
4. Base ref
5. Options
6. Model
7. Submit

Prompt, Repository, Base ref and Options are text boxes with a caret.
Prompt grows to fill the free space.
A prompt longer than the box scrolls.
The caret and the lines around it stay in view.

Left, Right, Up, Down, Home and End move the caret.
Backspace and Delete edit text where the caret is.
Enter adds a line in Prompt.
Repository and Base ref each hold one line with no spaces. Options holds one line.
A long line wraps at the width of the box.

Esc leaves New run and keeps what you typed.
Pressing n again shows the same prompt, repository and base ref.
The model goes back to your default.
Starting a run empties the composer.

Target offers `--repo`, `--new-repo` and `--s3-only`.
Repository accepts `cc:<name>`.
With `--s3-only`, Repository shows "not used with --s3-only".
Base ref is optional.

| Key | What it does |
| --- | --- |
| Enter in Prompt | Add a new line |
| Arrow keys, Home, End | Move the caret in Prompt, Repository and Base ref |
| Backspace, Delete | Edit the text at the caret in those boxes |
| Left/Right or Space in Target | Switch targets |
| Up/Down/Left/Right in Model | Move through selectable models |
| Home/PageUp in Model | Go to the first model |
| End/PageDown in Model | Go to the last model |
| Enter in Model | Confirm the model on screen |
| `d` in Model | Save the shown model as your default |
| Tab | Move to the next field |
| Shift-Tab | Move to the previous field |
| Enter in Submit | Send the run |
| Ctrl-S | Send from any field |
| Esc | Return to Runs; the typed text stays for the next `n` |
| Ctrl-C | Clear the box that has the keyboard when it holds text; with an empty box, quit |

The composer starts on your default model.
Repository starts with `default_repo` when you set it in config.
Command line starts do not use `default_repo`.

The composer has an Options box for command-line start options.
It sits right of Base ref, on the same row.
Write options as you would on the command line.

- `--rules <directory or .md file>` selects rules for this run. These replace the rules from `~/.config/ham/rules/`.
- `--no-rules` starts with no rules.
- `--skills <dir>` sends the skill folders of that directory in place of `~/.config/ham/skills/`.
- `--no-skills` sends no skills.
- `--continue <file>` selects a nudge file. This replaces `~/.config/ham/continue.md`.
- `--input-wait <minutes>` sets the answer wait. Use 0 to 43200 minutes, which is 30 days, the longest run. The run cuts the window to the time its session has left. With a wait above 0, a goal-loop run that stops on a question and changed no file, or that stops twice on a `BLOCKED:` line naming options (also after changed files), asks that question before it ends, and after your answer the loop goes on (see "The goal loop"); with 0 it ends as before.
- `--goal on|off` switches the goal loop on or off for this run.
- `--research` asks for web research in this run.
- `--no-research` turns web research off for this run.
- `--allow-third-party` lets identical downloaded third-party files through as findings.
- `--compute auto|microvm|instances` picks the session machine.
- `--container-signals <signals>` sets the container signals of this run.
- `--max-run-hours <hours>` sets the most hours the run may take in all, from 1 to 720.
- `--stall-window-minutes <minutes>` sets the window of the stall rule, from 1 to 240 minutes.
- `--command-grace-minutes <minutes>` sets how long a running command may hold the run with no changed file, from 0 to 1440 minutes.
- `--silence-minutes <minutes>` sets how long the engine may go without any output in this run before the harness cancels the prompt, in whole minutes from 1 to 60.
- `--provider-sharing on|off` agrees or refuses provider data sharing for this run.
- `--attach <file>` sends one of your files with the run; repeat it for more.
- `--keep-uploads` keeps the attached files after the run ends.
- `--customer-content` marks the start as carrying customer content (see "Customer content").

Put any word containing a space in single or double quotes.

An empty box uses your default rules directory, `~/.config/ham/rules/`.
It also uses your default nudge file, `~/.config/ham/continue.md`.
The answer window comes from config, or defaults to 30 minutes.

The box uses the same parser as the command line.
The same words start the same run in either place.

The empty box shows a dim hint with the words it takes, as many whole words as fit its width:
"--no-rules · --rules · --continue · --input-wait · --goal · --attach · --compute"

These errors appear on the message line:

- An option the box does not take, such as `--repo` or `--model`. Those options have their own fields.
- A word that belongs to no option.
- An option with no value.
- An unclosed quote.
- `--rules` together with `--no-rules`.
- An `--input-wait` outside 0 to 43200.

Nothing is sent when an error appears.

Submitting uses the same start as the command line form.
It uses `--direct` and `--model`.
A bad repository or model produces an error line in the composer.

### Dashboard

The Dashboard is the run screen. It is a chat.

The first line starts with this header:
`ham · Run <the whole run id> · <model name> · <state>`

`<state>` shows the run's status, such as active, complete, or blocked.
It shows "needs you" while Cline waits for an answer.
It shows `copy late, last saved <time>` while a copy of the work is late or could not be saved (see "Your work is kept").
`<model name>` names the model the run uses now.
After a provider failure, it names the new model, such as GPT-6.1 Sol instead of Claude Sonnet 5.5.
Another route for the same model leaves the name unchanged.
A fresh Cline session starts on the model you chose, so the header shows that name again until the next switch.
The status block, the card at the end of the conversation, keeps `Model  <the model you chose>`.
During the run, the line below it reads `Route  running on GPT-6.1 Sol after 1 switch` and carries any model-call trouble.
Under the Route line, a Region line names the Region and profile kind of that route, such as `Region us-east-1 (us. profile)`.
A finished run has no Route or Region line; its `Ran on` line says where it ended.
During model-call trouble, the header adds the cause after `<state>`: `active · provider error, try 2 of 4`, `waiting on the model provider`, or `every model route down for 30 min`.
These words disappear when the engine works again or the run ends.
The time the run has taken follows, such as `12m40s` or `1h02m`.
It counts while the run goes on and stops at the time the run ended.
The tokens and the cost follow when the client knows them.
They are marked with the turn they belong to, such as `113k tok · $0.14 · as of turn 3`.
Cline sends no usage while a turn runs, so the totals are read again each time a turn ends.
The header totals input, output, cache read and cache write tokens reported by the run's turns, matching the delivery card's sum.
With Cline and its goal loop on, which is the default, the totals also count a prompt that ended in a provider error and the goal-loop rounds Cline ran between prompts.
With the goal loop off, or with OpenCode, a prompt that ended in an error is not counted.
The extra counts come from a log file that Cline's session can write, and a model call that Cline never answered is not counted.
The totals are therefore an estimate of what the run used: they can be lower than the bill of your AWS account, and they are not billing data.
The header ends with `updated 2s ago`, the age of the last good read of the run.

The tokens and cost come from the run's detail.
The client loads that detail when the run opens.
It loads the detail again when a turn ends and when the zip is delivered.

On narrow screens, the header drops its tail first: the age of the last read, then the tokens, the cost and the turn label together, then the time.
It drops the model last.
The state and the model-call trouble words stay after the model is gone.

The name row sits directly under the header and shows the run's name.
The header line itself does not change.
The row is plain when the model wrote the name and dim when it is a seed.
A run you start from the New run screen shows its seed at once.
While the shown name is a seed and the run is less than 60 seconds old, ham reads the run's row about every 5 seconds and swaps in the model's name when it arrives.
It stops at the first model name, and at 60 seconds.
A name that arrives later shows when the Runs screen next refreshes.
ham also reads the run once when you open it.
The tags of the run follow the name on the same row, in dim text, after two spaces.
The row shows whole tags first, then `+N` for the tags that do not fit; `+N` stands alone when not even one whole tag fits.
The name keeps its place and its width first.
Each draw reads the run's effective tags from its row in the Runs list that the app holds.
The tags change when you change them with `/tag` and when the 5-second refresh of the Runs list brings new ones.
A run you opened before the Runs list was read shows none.
The name row is left out when the screen is under 20 columns wide or has no spare row.
On a short screen it goes first, so the conversation keeps its three rows.

The conversation sits under the header.
For a run whose image stores no conversation, its first row says "progress feed only: not the full conversation".
That screen shows updates the service sends while the run works.
A run that stores its conversation shows it in full; see "The full conversation".
Each Cline message shows only its last 500 characters.
These message updates arrive at most every 5 seconds, and once more when a message ends, so the last update of a message reaches its last words.
Tool updates show each call's title and status.

Your prompt comes first, with the role word `you`.
The prompt appears once the run's detail has loaded.
Cline's messages follow, marked `cline` or the engine's name.
They are drawn as Markdown: headings and strong text in bold, emphasis in italics, code in yellow, lists with bullets, quotes, tables and rules.
A link shows its text and then its address in parentheses, such as `docs (https://example.test/a)`; nothing is a clickable hyperlink.
A message with no Markdown in it is drawn as plain wrapped text.
Your words, tool calls, thoughts and notices are drawn as written.
A diff, when the conversation holds one, is coloured: added lines in green, removed lines in red, and the words that changed between a removed and an added line reversed.
While a search marks a message, that message is drawn as written, so the marks sit on the characters you searched for.
Selecting text copies what the screen shows.
Each tool call uses the role word `tool`.
Its title appears beside its status on the right.
The status is pending, running, done, or failed.
Service notices use the role word `notice`.

When the goal loop is on, its lines appear among the notices, in the order they happened:

- "Goal loop on: your prompt is the goal, and the engine checks it after each round." With `run.prompt_as_goal` off the line reads "Goal loop on: the engine checks the goal after each round."
  On OpenCode, where the harness drives the loop, the line reads "Goal loop on: your prompt is the goal, and the harness asks OpenCode whether it is met after each round." With `run.prompt_as_goal` off it reads "Goal loop on: the harness asks OpenCode whether the goal is met after each round."
- One counter line, for example "Goal loop: 7 rounds ended, the last one completed." A later round changes this line and does not add another.
- "Goal loop: continue sent." when the loop had stopped and one continue was sent.
  On OpenCode, where the harness drives the loop, each goal prompt that goes out has its own line: "Goal loop: OpenCode is asked once whether the goal is met." for the first, "... is asked again ..." for the later ones, with ", after your message 1" when your message began the round before it. A goal prompt that your message took the place of has no line.
- "Goal loop: your message 1 is part of the goal now; Cline's goal prompts after it quote it." when a message you sent joins the goal, and "Goal loop: your message 1 orders a stop, ..." when a message whose first word is Stop ends the loop (see "Messages to a working Cline").
- "Goal loop: Cline called the goal-complete tool." with "Cline's summary: ..." after it when Cline wrote one. This says what Cline did.
  It does not say that the work was checked.
- "The harness ended the run: ..." when a stopping rule ended the run. After two blocked rounds the engine's last line shows apart, in bold, as
  "BLOCKED: ...". These lines never change the label of the run, which is the one the run finished with.
- Three quiet lines in grey: the loop is off, the round log is missing, and the goal was set again for a new session.

A question that needs you keeps its own card.

The harness can record facts it read at the end of a run.
When the last test run in the run log is red, the status card shows one line under the outcome, marked with `!`.
An example is `The last test run in the run log is red: pytest exited 1 and 2 failed.`
A stage of an earlier version writes the same fact as `The last entry of the run log is a red run: ...`.
The line is a fact the harness wrote down, as it wrote it.
It says nothing about whether the work was checked, and the outcome label stays the one the run finished with.
`ham pull` and `ham watch` print each such fact as an `Observed` line under the `Outcome` line.

When the harness ends a run because Cline kept calling tools inside one round with no changed file and no new text, the brake card says `Cline kept calling tools inside one round, but no file outside the lifecycle records changed and no new text appeared, so the harness ended the run.` The label of the run names the reason in the same words as the harness wrote them.

The conversation follows its end.
Scrolling up stops this.
A row at the foot of the conversation, "[ Jump to bottom ↓ n new ]", counts the new blocks.
End or `G` follows the end again.

The keys below scroll the conversation.

Cards sit at the conversation's end, in this order:

- "status" shows run details and starts open. It shows the state. It shows the model; the title shows it too. The session names the model it ran on. Until a session does, `ham` shows the model you asked for in the New run screen, else the model the run index holds for the run. It shows where a run that switched models ended. It shows the whole outcome label, wrapped when it is long. It shows the facts the harness recorded at the end of the run, one line each under the outcome. It shows the pull request.
- "agents N" shows the agent table and starts folded.
- The blocked panel or ended-early panel appears when the run stops.
- "Cline needs you" shows an open question with its keys.
- "delivery" appears when a zip is delivered.

The mark ▾ means a card is open.
The mark ▸ means a card is folded.
Tab selects the next conversation block.
Shift-Tab selects the previous block.
Shift-Tab selects the last block when none is selected.
Space opens or folds the selected block.
Space does nothing when the block has no body to fold.

A reconnect banner appears under the header when a poll fails and stays failed for a second.
Before the first good read it waits five seconds.
It uses reverse video.
It says "⟳ Connection lost, retrying (3 s): <reason>; the run keeps going in AWS; showing the last state read".
Before the first good read it says "Cannot connect yet, retrying" instead.
The count is the time since the last good read.
The banner goes at the next good read.
Under the conversation come the result panel or the preview of a command, the pinned message box, one notice row and the key line.

These keys work in browse mode.
A run opens in typing mode, with the message box focused, so press Esc first.
Until then `a`, `c`, `d` and `o` are letters in the box (see [The message box](#the-message-box)).

| Key | What it does |
| --- | --- |
| Up/Down or `j`/`k` | Scroll the conversation one line |
| PageUp/PageDown | Scroll it a page |
| Home or `g` | Go to the top |
| End or `G` | Go to the bottom and follow the end |
| Tab | Select the next block of the conversation |
| Shift-Tab | Select the previous block, or the last when none is selected |
| Space | Open or fold the selected block |
| `a` | Open Artifacts |
| `c`, then `c` again | Cancel the run. The first `c` shows the same preview as `/cancel`; the second counts after 0.3 seconds |
| `C` | Clone the run's repository, the same way as `ham clone <runId>`: it fetches the zip itself when it is not on this machine, and clones into the directory you started ham in. For another directory type `/clone <runId> <dir>` |
| `o` | Open the pull request, or else the download link, in your browser |
| `d` | Download the zip again |
| `y` | Copy the selected block; with none selected, the pull request link when the card has one (the key line says `y copy PR link`), else the last answer of Cline |
| `p` | Send a message to the same Cline session. A "Cline needs you" question must be open. |
| `s` | Start a fresh Cline session on the same files. Include a message if you type one. |
| `m` | Pick another model for Cline. This opens Models. |
| `f`, then `f` again | Finish the run with what exists. |
| `R`, then `R` again | Resume every paused and stalled run of your list, as `/resume --all` does. |
| `n` | Open New run |
| Esc or `r` | Return to Runs |
| `q` | Quit |

The first `c` shows the preview of `/cancel` above the message box.
It names the run and ends "press c again to cancel run <runId> · Esc withdraws it".
The second `c` counts only when the preview is 0.3 seconds old; an earlier one, such as a key held down, is ignored and the preview stays.
The preview then adds the line `too soon: a second c within 0.3 s of the first is ignored; press c again`, so a press is never dropped without a word.
The line goes with the preview, and the 0.3 seconds still run from the first `c`.
Esc withdraws the preview and stays on the run screen.
Any other key withdraws it too and then does what it always does.
Alt and `c`, which a terminal sends when Esc and `c` arrive at once, is the letter `c` in browse mode.
The run that is cancelled is the one the preview named.
The first `f` shows "press f again to finish run <runId> with what exists" on the notice row.
Any key other than `f` withdraws that question and clears the line.

`p`, `s`, `m` and `f` work only while a question is open.
The question must offer the key.
Otherwise, a notice line says why.

The cancel key sends the same request as:

```bash
ham cancel <runId>
```

On a direct run, cancellation asks Cline to stop.
It keeps the work.
See the "Stopping a run" chapter.

#### Searching the conversation

In browse mode, `/` opens the search bar.
The bar sits one row above the message box.
In typing mode, `/` is text.

While the bar is open, every character joins the query.
This includes `n`, `q`, `c`, and the other hotkeys.
Matching ignores case.
A query of only blanks finds nothing.
The query is cut at 256 characters.

The bar shows the current match number and total matches.
For example, `/query  3/17` means match 3 of 17.
With no match, the bar says "no matches".
The search keeps at most 10,000 matches.
At that limit, the bar reads `1/10000+`.

Typing moves the view to a match.
It picks the first match at or after the first-row block.
If the view follows the end, it picks the newest match.
The match moves to the middle of the view.
Every match is marked in the conversation.
The current match uses another colour.

Enter accepts the search.
The bar stays visible.
The marks stay visible.
Then `n` moves to the next match.
`N` moves to the previous match.
Both wrap at the ends.
The bar says "wrapped" when this happens.
Before Enter, `n` is part of the query.
After Esc, `n` is "new run" again.

Esc while typing cancels the search.
The view returns to where it was.
Esc after Enter only clears the marks.
Esc never leaves the run screen while a search is open.

The search reads the heads and bodies of blocks.
It skips the role words: you, cline, tool, notice.
It also skips the line "progress feed only".

A match inside a folded card opens that card.
An agents table row can contain such a match.
The card closes when the search moves on.
It also closes when the search is cancelled.
After Enter, the open card stays open.

New events update matches while a search is open.
These updates do not move the view.
Leaving the run ends the search.

While typing, the key line shows:
"Enter accept · Esc cancel · ↑↓ previous and next match"

After Enter, the key line shows:
"n next · N previous · Esc clear the search"

| Key | Action |
| --- | --- |
| Backspace | Remove a character. |
| Ctrl-W | Remove a word. |
| Ctrl-U | Clear the query. |
| Down or Ctrl-N | Next match while the bar is open. |
| Up or Ctrl-P | Previous match while the bar is open. |
| `n` | Next match after Enter, wrapping at the ends. |
| `N` | Previous match after Enter, wrapping at the ends. |

#### Links on the delivery card

Once the run has delivered its zip and the zip has downloaded, the card's Link line is one short line. This example uses made-up values:

```text
Link      s3 · python-calc-<runId>-abc1234.zip · expires 06:12 MDT · o open · d download
```

`s3` names the host of an S3 link. Next come the zip's file name and the time the link stops working. The time uses your machine's time zone and shows its abbreviation. A narrow terminal cuts the file name short in the middle; the end of the name stays. The line always fits on one screen line. The dashboard never draws the download link itself, and no notice or error message holds it.

From then on the footer lists the link keys first, as `o open · d download`.

- **`o`** opens a link in your default browser. If the run has a pull request, `o` opens it; the footer then reads `o open PR`, and the Link line lists only `d download`. Without a pull request, `o` opens the download link. `ham` makes that link when you press the key, so it never opens a link that has expired.
  - On macOS `ham` runs `open`; on Linux it runs `xdg-open`. The variable `HAMH_OPEN_COMMAND` names another program instead. The program gets the link as its one argument, and no shell reads it. `ham` opens only `http` and `https` links.
  - The notice line says `opened the download link in your browser` or `opened the PR link in your browser`. If the program is missing or fails, it says, for example, `could not open the link: could not run xdg-open: ... (set HAMH_OPEN_COMMAND to a program that opens a URL)`. The message never holds the link. The zip download link is a bearer link. It is never copied. If no browser opens it, the notice line shows that failure message. Then `d download` on the Link line saves the zip instead. If no browser opens the PR link, `ham` copies it to the clipboard. This happens on the same key press. The notice line says `could not open a browser: copying the PR link instead`. The clipboard answer follows it, for example `could not open a browser: the PR link is copied. Copied 25 bytes with OSC 52.`
  - When your machine's clock passes the time on the Link line, the line reads `expired 05:40 MDT` and offers `o new link · d download`. Pressing `o` opens a link made at that moment.
- **`d`** downloads the zip into the download directory again. It uses the same code as `ham pull`: a new link, ranged downloads and the SHA-256 check. A file that is already in place and matches is kept, so nothing is fetched twice. An expired link is replaced once.
  - While it runs, the card keeps all its lines, and the Zip line reads `Zip       downloading <n> bytes…`. When it ends, the notice line reads `saved <path> (sha256 matched)`.
  - If a repeated download fails, the earlier zip stays on the card and the notice line reads `download failed: <reason>`. If the first download of the run failed, the card reads `download failed: <reason>` and `d try again, or run: ham pull <runId>`.

`o` does nothing until the run has a pull request or a zip, and `d` does nothing until the zip is delivered. The notice line then says `there is no link yet: nothing is delivered` or `nothing is delivered yet, so there is nothing to download`. While the zip is still downloading, `d` says `the zip is already downloading`.

Output that is not the dashboard prints the whole link on one line that you can copy. This holds for `ham watch` without a terminal, for `--json`, for `ham pull` and for `ham link <runId>`.

The whole link lets anyone who holds it download the zip until it expires, so a script or a log that keeps this output keeps a working link. Turn it off with `ham config set ui.signed_links off`, or set `HAMH_NO_SIGNED_LINKS=1` (also `true`, `yes` or `on`), which turns it off whatever the file says. While it is off, `ham pull`, `ham pull --json` and `ham watch` without a terminal (lines and `--json`) print the link without its signed query: the Link row keeps the address of the zip and its expiry, and the JSON `url` (`download.url` of `ham watch --json`) holds the same cut link. The zip is still downloaded and its SHA-256 checked. Each such command writes one line on standard error that says the signed part is left out and that `ham link <runId>` prints the whole link. `ham link <runId>` prints the whole link whatever the setting.

Direct runs have no approvals.
Cline runs with auto-approve on.

### The full conversation

You see the stored conversation when the run's image stores it.

You see every message from Cline.
You see every tool call, including its input and output.
Tool calls are folded.
You press Enter or Space to open them.
You also see plans and the end of each turn.
Your own messages appear too.
Cline's thoughts are not stored.

You load the conversation in pages of 32 chunks.
Loading starts at the end of the run.
You load older chunks by scrolling to the top.
Your view stays on the block you were reading.
A working run is read again every 3 seconds.
An ended run is not reread after reaching its end.

You see the progress feed while the stored conversation has not arrived.
You also see it when the image stores no conversation.
Its first row says "progress feed only: not the full conversation".
A run from an older image keeps that row.

If reading fails, you see this notice:
"could not read the stored conversation yet (...); showing what the run reported, and trying again".

ham tries again after 10 seconds.
The next waits are 20 seconds, then 40 seconds.
After that, ham tries again every 60 seconds.

You see holes as visible lines.
Each line includes chunk numbers or a count when known.
The lines are:

- "[chunk unreadable]"
- "[storage failed]"
- "[dropped under load]"
- "[cut: a size limit]"
- "[withheld by redaction]"
- "[conflict: two writers overlapped]"
- "[an earlier session stopped without closing its conversation: its last lines may be missing]", with the chunk it follows, in a run that went on in a new session
- "[the last session's conversation was not closed: its last lines may be missing]", as the last line of a run whose last session did not close its conversation. The line is left out only when both conditions hold: the conversation ends with "the conversation was closed cleanly", and the run's events, or the time at which the service started the run's last session, show that the session that closed the conversation was the run's last session. When a later session started or was named by the service and stored nothing, the line stays. The conversation of a previous run shown above the divider keeps the line

Thoughts and binary output are left out on purpose.
You do not see holes for those omissions.

A record kind ham cannot name appears under its label.
You see it as a collapsed block.
The record is never dropped.

Each stored conversation block is the engine's text.
It never gets the "you" role.
It never becomes a card.
It never offers a key.
It is never run as a command, whatever it says.

Your prompt comes first.
Service notices appear among engine blocks by the time they happened.
Your own messages appear among those blocks by their times too.
The engine's own records keep their order.

You see the newest message tail while storage trails the live feed.
It appears as a live line: "live · not stored yet".
That line stays until storage holds the text.

You see the same view after closing ham and opening it again.

### Models

Models lists the models the open question offers.
Each row shows the model name.
Each row also shows its context size.

| Key | What it does |
| --- | --- |
| Up/Down or `k`/`j` | Move through the models. |
| Enter | Pick the model. This opens Reply. |
| Esc | Return to Dashboard. |

### Reply

Reply is a typing screen for the message of an answer.
It shows the question's title above the text.
It also shows Cline's last words above the text.

| Key | What it does |
| --- | --- |
| letters and Enter | Type the message. Enter adds a new line. |
| Backspace | Delete the last character. |
| Ctrl-S | Send the answer. |
| Esc | Return to Dashboard. The text stays while the question is open. |

A message takes some text of at most 262,144 bytes (256 KiB).
After `s` or a model pick, the message is optional.
The answer is the same request as `ham say`, `ham new-session` or `ham try-model`.

### Settings

The Settings screen shows every setting in `config.toml`, the settings file, and the six settings of the Cline engine file.
It changes settings in place.
Open it with `s` on Runs or `/settings` in a run's message box.

| Key | What it does |
| --- | --- |
| Up/Down or `k`/`j` | Move the mark. |
| Home | Jump to the first line. |
| End | Jump to the last line. |
| Enter | Change the marked setting. |
| `u` | Use the default by removing the key from `config.toml` or, on an engine row, from the engine file. |
| `e` | Open `config.toml`, or the engine file on an engine row, in `$VISUAL`, else `$EDITOR`, else `vi`. |
| Esc | Go back to the screen that opened Settings. |
| `q` | Quit. |

Each setting has one row.
The row shows the setting's name and its value in force.
It also shows the value's source and when changes take effect.
The source reads `default`, `file`, or `env` followed by the variable name.
For example, it may read `env HAMH_NOTIFY`.

Changes to Notifications, Bell, Mascot and Mascot motion take effect now.
Other changes take effect at the next run.
Some take effect at the next New run screen.
Others take effect after restarting ham, the terminal app.

The rows have five groups:

| Group | Settings |
| --- | --- |
| Run | Model, Answer wait, Test report, Goal loop, Rules, Skills, Web research, Lifecycle flow |
| Cline engine | Reasoning effort, Command time limit, Compaction, Compaction trigger, Tools switched off |
| Interface | Mouse, Notifications, Bell, Mascot, Old-name notices, Mascot motion |
| Paths | Default repository, Download folder |
| Connection | Service address, Region, AWS profile |

The line "Locked by the harness" appears below the rows.
It stands for seven classes that no file or flag can change.
These are credentials, provider, telemetry, processes, approvals, network and owned elsewhere.
The line is always one row.
It names the classes that fit the window, in that order, and ends with a count of the ones it leaves out.
At 80 columns it reads "credentials · provider · telemetry · +4 more".
A wide window names all seven.
Enter on that line shows each class and its reason.
Esc closes the list.
On a short window the list scrolls so that the marked line stays in view with the classes under it.

Enter writes the explicit opposite value for a switch.
The switch rows are Test report, Goal loop, Rules, Skills and Web research.
Notifications, Bell and Mascot motion are switches too.
A switch showing "stage default" is turned off.
For Mouse, Enter goes through off, auto and on.
For Mascot, Enter goes through ascii, off and auto.
For Lifecycle flow, Enter goes through full, quick and auto.

Answer wait opens a one-line box.
Default repository and Download folder open the same kind of box.
So do Service address, Region and AWS profile.
Type the value, then press Enter to save.
Esc cancels.
A wrong value keeps the box open and says why.

Model opens the list of models you can choose.
Up/Down move the mark.
Enter chooses the model.
Esc cancels.

The `Cline engine` group shows the six settings of `engines/cline.toml`.
Its rows sit between the Run rows and the Interface rows.
Each row shows its value in force, its source and when a change takes effect.
The source reads `file` when the engine file sets the key and `default` when it does not.
A change takes effect at the next run.
Without a setting, Reasoning effort reads `model default`, Command time limit `600 s`, Compaction `agentic`, Compaction trigger `0.90`, Context window `max` and Tools switched off `none`.
For Context window, `max` uses the smallest proven window among the run's routes.

Enter on Reasoning effort goes to the next level: default, off, low, medium, high, xhigh and round again.
Enter on Compaction does the same through agentic, basic and off.
Enter on Tools switched off goes through none, `spawn_agent`, `fetch_web_content` and both.
Enter on Command time limit, Compaction trigger or Context window opens a one-line box.
Type a number and press Enter to save. Context window also accepts `max`.
Esc cancels.
A value the check refuses stays in the box and the box says why.

On an engine row, `u` removes the key from the engine file, so the default applies again.
On an engine row, `e` opens `engines/cline.toml` in `$VISUAL`, else `$EDITOR`, else `vi`.
After the editor ends, Settings reads both files again.
The first change creates the file with `schema = 1`.
Only the line that changes is written, so the file keeps its comments, its order and every other line.
A change to the engine file asks for no second Enter and shows no note about older builds, because an older ham does not read the `engines/` folder.

When `engines/cline.toml` cannot be read as TOML, the engine rows are read-only.
That happens for a syntax error, a NUL byte, a file that is too large, text that is not UTF-8, or a file written for a newer schema.
Enter then shows `engines/cline.toml cannot be changed here until it can be read; press e to edit the file`.
The screen lists the problems under the rows, with their lines.
It shows at most three, then a line that counts the rest and says that `ham engine cline check` lists them.
A file that is valid TOML but holds a refused key still lets you change the other settings.
No engine file can set the seven locked classes of the `Locked by the harness` line.

The file keeps its comments, its order and every other line.
Only the line that changes is written.
After `u`, a later change to the default reaches you.
After the editor ends, Settings reads the file again.

The first change adding a table shows a note before saving.
The tables are `[run]`, `[research]` and `[ui]`.
The note waits for a second Enter.
Older builds of ham refuse a file that holds a table.
The note explains how to go back.
Run `ham config unset <key>`.
Or delete the table and `configVersion` lines.
Esc cancels.

Some changes ask you to type the setting's name before the second Enter.
These are Service address, Region, AWS profile and Download folder.
For example, type `region` when asked.
These settings decide where requests go or who signs them.
They also decide where downloads land.

Settings opens read-only when `config.toml` cannot be read as TOML.
It shows the problem and its line.
Causes include a syntax error or a NUL byte.
The file may also be too large or nested too deep.
Only `e` and Esc work in this case.

A file with a bad key shows its problems.
You can still change the other settings.
A file written by a newer ham can be read here.
It cannot be changed here.

### The message box

The Dashboard, the run screen, has a message box below its content.
The box sits above the key line.
It grows with its text, up to a third of the screen height.
It is at least three rows tall.

A run opens in typing mode, with the box focused.
In typing mode, letters become text.
No letter acts as a command.
The box title says "Message to Cline".
A marker appears with the title.
The terminal's cursor sits at the caret.

Esc returns to browse mode and keeps your text.
The dashboard keys work as before in browse mode.
The box title then says "Message to Cline · i or Enter to type".
Press `i` or Enter to start typing again.
Esc in browse mode returns to the Runs screen.

Enter sends the text, and what it does depends on the run.
It answers Cline's open question, sends a message to a working Cline, prepares a follow-up on a finished run, or offers to start a blocked run again.
The box title says which.
The next section describes each case.

A line that starts with a slash and a command word is a command, not a message.
The next section describes the commands.

A paste never sends, with or without bracketed paste.
In typing mode, a bracketed paste is inserted whole.
A paste over 150 characters, or of three lines or more, shows as `[Pasted 3 lines]`, drawn in cyan, and its text is kept aside.
A second paste of the same size is `[Pasted 3 lines #2]`.
Tab expands the placeholder under the caret into the text that was pasted.
Backspace at the end of a placeholder and Delete at its start take the whole placeholder.
Sending, the history and the editor use the text that was pasted, never the label.
The pasted text lives in memory with the draft and goes when the draft is sent or emptied.
Without bracketed paste support, the terminal sends pasted text as key presses.
Keys less than 30 milliseconds apart count as a burst.
Enter inside a burst adds a new line.
The first key of a burst is part of it.
So ham waits a moment before it acts on a key you press alone.
Text typed in a text box, the arrow keys, Home, End, PgUp and PgDn are not delayed.
Enter in the message box sends or confirms only when no other key follows it in that moment.
The hotkeys of browse mode still act when they come in a burst.
No key can send within 150 milliseconds after a paste or burst.

Alt and a letter usually works like Esc followed by that letter.
The terminal sends this when you press Esc and the letter at once.
The exceptions are `b`, `d`, `f`, `h`, `n`, `p` and `v`.
These are word keys in the text editor.
They are not read as hotkeys.

Each run keeps its own draft in memory while ham runs.
Nothing is written to disk.
Quitting with an unsent draft shows this warning once:
"unsent text is lost when ham ends: press Ctrl-C or q again to quit"

The bottom key line shows the keys for the current mode.
In typing mode, it says that the dashboard keys come after Esc, with as many of them as the width allows.
From 97 columns wide it reads:
"Enter send · Ctrl-J new line · Esc browse, then a artifacts, c c cancel · Ctrl-C clear, then quit"
Once the run has a link, `o open` and `d download` join the keys after Esc, and the line needs more columns for them.
From 84 columns it reads "Esc browse, then c c cancel", and from 80 columns "Esc browse (c c cancel)".
On a narrower screen the line is "Enter send · Ctrl-J new line · Esc browse · Ctrl-C clear, then quit".
A run that has ended has nothing to cancel, so its line names no cancel key: after Esc it names `a artifacts`, with `o open` and `d download` once a link exists, and `R resume` on a paused or stalled run that `R` resumes, or `R resume all` when `R` would resume more runs than that one.

| Mode | Keys | What they do |
| --- | --- | --- |
| Browse | `a`, `c c`, `C`, `o`, `d`, `p`, `s`, `m`, `f f`, `n`, `q`, Esc, `j`, `k`, `g`, `G`, PgUp, PgDn | Work as before. |
| Browse | `r` | On a blocked run, offer to start it again with the request it was started with. Press `r` again, 0.3 seconds or more later, to start it. On any other run, go back to the Runs screen, as before. `c` on a blocked run starts no cancel; the run has ended. |
| Browse | `w` | Withdraw the chosen message. With no choice, withdraw the newest message that nobody has claimed. |
| Browse | `x` | Show a preview confirming a held message or one that may have reached Cline. Use the only waiting message. When two or more wait, use the chosen message. With none chosen, choose the first. |
| Browse | `h` | Choose the next message waiting for confirmation. Wrap around. |
| Any | Ctrl-O | Open the box that searches your runs and their conversations. |
| Any | Ctrl-L | Repaint the whole screen, on every screen and in either mode. Use it when part of the screen was not drawn again after you switched to another app and back. See "Repainting the screen". |
| Browse | `i` or Enter | Start typing. |
| Browse | Esc | Go back to the Runs screen. |
| Typing | Enter | Send. The text answers Cline's open question, goes to a working Cline as a message, prepares a follow-up on a finished run, or offers to start a blocked run again. A command runs or shows its preview. |
| Typing | Alt-Enter | Send the whole box to Cline as chat, exactly as typed: no command is read from it, nothing is trimmed, and a leading space, a `//` or a second line stay. This needs a terminal that reports the key (see "Keys that depend on your terminal"); `/send <text>` works everywhere. Inside a burst it adds a new line. |
| Typing | Ctrl-J or Shift-Enter | Add a new line. Ctrl-J works in every terminal; Shift-Enter only where the terminal reports it (see "Keys that depend on your terminal"). |
| Typing | Backslash before Enter | Add a new line. The backslash goes. |
| Typing | Arrow keys, Home, End, Backspace, Delete | Edit at the caret. |
| Typing | Up on the first row, Down on the last row | Walk through the lines you sent, newest first, then the earlier messages of this run, including its prompt, then the prompts of your earlier runs. Down past the newest gives your draft back. |
| Typing | Ctrl-R | Search those lines. The row under the search bar shows the match with every place where your query occurs in reversed bold text. Type to narrow, Ctrl-R again for an older match, Enter to take the match, Esc to keep your draft. |
| Typing | Esc | Give the draft back when a recalled line is on screen; otherwise return to browse mode and keep the text. |
| Typing | Ctrl-C, with text in the box | Clear the box. |
| Typing | Ctrl-C, with an empty box | Quit. Unsent text elsewhere triggers the unsent-text warning. |
| Typing | Tab | Expand the `[Pasted n lines]` placeholder under the caret. |
| Typing | Ctrl-G | Edit the draft in your editor (`$VISUAL`, else `$EDITOR`). |
| Typing | Ctrl-L | Works while you prepare a follow-up on a finished run. The follow-up panel must be open. Adds Cline's last message after your text and the digest. The message goes at the end of the box. It is marked as written by Cline and untrusted. It is cut to 1,500 characters. A second press adds nothing. The key also repaints the screen, with or without the panel. Outside a prepared follow-up it repaints and says what it is for. |
| Typing | Ctrl-U | Does nothing. |

### Keys that depend on your terminal

ham does not ask the terminal for keyboard enhancement.
It does not enable the kitty keyboard protocol, which reports keys like Shift-Enter separately.
Most terminals send the same code for Shift-Enter and Enter.
ham then sees Enter and sends the text instead of adding a line.
Shift-Enter needs a terminal set up to send it separately.

Alt-Enter needs Alt, called Option on a Mac, sent as an Escape prefix.
Without Option set as Meta, Mac terminals do not report Alt.
In Terminal.app, select "Use Option as Meta key" under Settings, Profiles, Keyboard.
In iTerm2, set the Left Option key to "+Esc" under Profiles, Keys.

Ctrl-J adds a new line in every terminal.
A backslash before Enter adds a new line too, and the backslash goes.
`/send <text>` sends text as chat exactly as typed in every terminal.
It is the form of Alt-Enter that works everywhere.
Only Shift-Enter and Alt-Enter in the key tables depend on the terminal this way.
ham does not ask the terminal to report them.

Sources: https://iterm2.com/documentation-preferences-profiles-keys.html, https://support.apple.com/guide/terminal/keyboard-shortcuts-trmlshtcts/mac, https://vtdn.dev/docs/keyboard/kitty-keyboard.

### The draft in your editor

Ctrl-G opens the draft in your editor: `$VISUAL` if it is set, else `$EDITOR`.
The value may carry arguments, such as `code --wait`.
It is split like a shell line, with quotes and backslashes, and started without a shell, so `;` and `&&` are only characters.
ham does not guess an editor: with neither variable set the notice row says `no editor: set $VISUAL or $EDITOR`.

ham hands the terminal to the editor and takes it back when the editor ends.
The draft goes to `draft.md` in a private directory under your temp directory (mode 0700, the file 0600), with the text of every pasted block put back.
The directory is removed when the editor ends.
What you save replaces the box.
It counts as pasted text, so a command in it shows its preview before it runs.
An unchanged draft leaves the box alone.
An editor that exits with an error, or removes the file, leaves the box as it was.
An editor that returns at once with nothing changed is usually one that opens a window and returns; the notice row then suggests its wait flag, for example `code --wait`.

### History of the message box

The history lives in memory for as long as ham runs.
It holds the lines you sent, newest first, then the earlier messages of the run on screen (its prompt among them).
Nothing is written to disk.
A line that comes back from the history is treated like pasted text: a command in it shows its preview before it runs.
Editing a recalled line ends the walk; Up then starts a new one from what the box holds.
After those, Up and Down reach the prompts of your earlier runs, newest first.
They come from the Runs list, which gives each run only a title: the first line of its prompt, cut at 80 characters with an ellipsis.
The run on screen is not listed again; its own prompt is in the history already.
The box shows the title at once and fetches the full prompt from the run, one request for each run.
The full prompt replaces the title when it arrives, but only if you have not changed the box since.
While it is on its way, Enter sends nothing and the notice row says why.
The wait ends when the prompt arrives, when the fetch fails, when the stage returns something that is not that run's prompt, or after 10 seconds at the latest.
In the last three cases the notice row says that only the first line of the prompt is in the box.
Enter then asks once: the first Enter says so, and a second Enter sends the line as it is.
Edit the line or press Esc to change it instead.
Ctrl-R searches these titles too, and a match you take is fetched in full the same way.
`ham watch <run>` reads the Runs list once, so these prompts are there when the chat opens without the Runs screen.
A prompt that was fetched is kept for as long as ham runs.

In the Ctrl-R search, the row under the bar shows the matching prompt on one line; a line break shows as ⏎.
Every place where your query occurs is reversed and bold, so the marks show without colour.
Letter case does not matter, and an empty query marks nothing.
A prompt wider than the terminal is cut around the first occurrence, with an ellipsis on each side that was cut.

### What the run keeps of your prompt and messages

A long run can outlast what Cline keeps of its conversation: Cline shortens a long conversation itself (`context.compaction`), and after that it holds only its own summary of your prompt.
From the first session on, the harness keeps an exact copy of your prompt in the file `task.md`, and every message you send that reaches Cline in `user-messages.json` beside it (issue 1301).
Both sit in the session machine's context directory, outside the repository.
Cline can read them and cannot change them.
Nothing of them reaches a commit, a copy of the work, the zip or a pull request.
The variable `HAMH_TASK_FILE` in Cline's environment names `task.md`, and the run's first prompt names it in one line before your text.
After a prompt in which Cline compacted the conversation, the next prompt the harness sends in that session asks Cline to re-read your request and your messages from those files before it answers whether the work is done.
The default `continue.md` and the lifecycle rule `10-lifecycle.md` say the same: an item whose wording Cline lost is read again from `$HAMH_TASK_FILE`, not reported as lost.
A session machine that cannot write the files runs as before, without them.

### What the first prompt says about Python test packages

A Python project can name the packages of its tests in an extra of `pyproject.toml`, under `[project.optional-dependencies]`, called `test`, `tests` or `testing`.
Before the first prompt of each session, the harness asks the session's `python3` whether it has the packages of that extra and of `[project] dependencies` (issue 1275).
It reads the extra with the same rule the test report uses for its install step (see "The test report").
When a package is missing, the first prompt starts with one line before your text, written by the harness.
The line names the extra and the missing packages, and gives the command that installs the extra with `[project] dependencies` for the session's Python, for example `python3 -m pip install --user -q pytest==9.1.1 mpmath==1.4.1`.
The harness installs nothing itself: the engine runs the command, and pip installs through the session's package proxy.
The question takes the folder it runs in off Python's import path before it imports anything else, so a module at the root of your repository (an `email.py`, say) is not imported by the question; it works with Python 3.8 or later, the versions that have `importlib.metadata`.
A project without such an extra, a project whose test packages are all installed, an extra the test report takes no packages from, and a question the session's `python3` cannot answer get no line, and the first prompt is your text as before.
A later session of the same run starts on a new machine, so its first prompt carries the line again when the packages are missing there.
The line is a stage setting (`AGENTD_DIRECT_TEST_EXTRA_LINE`, on by default); no setting of `ham` changes it.

### Messages to a working Cline

Your message box title shows what Enter will do.

After "Message to Cline", you see one of these titles:

- "Enter: Send next to run <first 8 characters of the run id>"
- "Enter: Answer question"
- "Enter: Prepare follow-up from commit <7 characters>: new billable run"
- "Enter: Prepare follow-up from the delivered result"
- "Enter: Interrupt run <id> (/now)"
- "Enter: Retry blocked run <first 8 characters of the run id>: new billable run"
- "Not available: Cline is not waiting; /cancel stops the run"
- "Not available: run paused; Esc, then R resumes it" on a run that ended paused, and the same with `stalled` on a run that ended stalled; it ends "R resumes 3 runs" when `R` would resume three runs, and "R resumes all" when ham has not read your list of runs or the count has four digits or more
- "Not available: the run has ended" on any other run that has ended and has nothing to follow up from

The interrupt title appears when your text starts with `/now`.
When more than 3 messages are waiting, the send and interrupt titles end with "· <n> waiting".

**Answer a question**

When Cline asks a question, Enter sends your answer.
You stay in the same Cline session.
Your answer is sent as a message.
After Enter, the box empties.
A row appears above the box: `you <your text> — sending`.
When the service takes the answer, the row reads `sending: waiting for Cline to take it`.
Your answer appears in the conversation as your own block, labeled `you`.
When Cline takes the answer, the question closes.
The row disappears.
Your answer block stays.
If the service refuses the answer, your text returns to the box.
The notice line shows the service's words.
No row remains.
No answer block remains.
Enter is bound to the question the title showed.
If the question closed or was replaced less than 300 ms before your key, Enter is blocked once.
Your text stays in the box when Enter is blocked.

**Send a message while Cline works**

If the run takes messages, Enter sends your text.
Your message arrives after the current turn.
It becomes its own turn.
Your message box empties.
A row above the box shows your message.

An older run's image may take no messages.
Your text then stays in the box.
You see this notice:

"Cline is not waiting for an answer; /cancel stops the run and keeps the work"

**Retry a blocked run**

A run that ends as `blocked` delivered nothing, and its session is over.
It takes no answer and no message, and there is nothing to cancel.
The blocked card at the end of the conversation reads "blocked · r retry" and gives the reason.
The box title reads "Enter: Retry blocked run <first 8 characters of the run id>: new billable run".
The key line reads `r retry` where it read `c cancel`.
In typing mode it ends with "Esc, then r retry" from 87 columns.
On a narrower screen, down to 77 columns, the line reads "Esc browse (r retry)" in place of "Esc browse" and has no such ending, so it is whole at 80 columns.
The words after Esc name `a artifacts` when the line has room, and never a cancel key.

Enter on your text, `r` in browse mode and `/retry` give the same offer.
Nothing starts yet.
The panel above the box says what a retry does.
It starts a new billable run with the same request as the blocked run: the same prompt, target, model, rules, skills, settings and attachments as when you started it.
`ham` sends none of that.
The service keeps the request and starts it again.
The panel names the target once the run's details have arrived.
It says the new run is linked to the blocked one and that the new Cline receives the request alone, without the blocked run's history.
When the box holds text, it also says "Your text stays in the box and is not sent."
The panel wraps its sentences to the width of the screen, so none is cut.
On a screen too short for the whole panel, the last row of the panel still reads "Enter starts it · Esc cancels", so the key that starts the run is in view before you scroll.
The border says that the panel holds more, and PgUp and PgDn scroll the sentences above that row and keep the offer.
When the whole panel fits, PgUp and PgDn do nothing and the offer stays.

The second Enter, or the second `r`, starts the retry.
It counts only 0.3 seconds or more after the offer; an earlier press is ignored.
Esc withdraws the offer and keeps your text.
Any other key withdraws it and does what that key does.
When the service has started the run, ham opens it.
Your text moves to the box of the new run.
The notice reads "the retry of run <blocked id> started".
When the answer comes while another screen shows, the notice reads "started run <new id>, a retry of run <blocked id>".
When the retry does not start, your text stays in the box and the blocked run keeps the reason as a card titled `retry did not start`.
The notice line says the reason when it fits 80 columns; otherwise it points to the card.
It ends with "your text is kept" only when the box holds a text: after `/retry` the line you typed was the command, and the box is empty.
The card stays until a later retry of the run starts, for as long as ham stays open.
ham keeps the card in memory, and the service keeps no record of a retry that did not start, so the card is gone when you open ham again.

The new run carries the same request.
A rule, a skill or a setting you changed since the blocked run started does not travel.
The New run screen starts a run with the changes.
If the blocked run was a follow-up, the retry starts from the same earlier commit.

A blocked run has one retry.
Pressing `r` again, or on the blocked run again from the Runs list, returns the run the first retry started.
If the new run blocks too, retry the new run.
The Runs list marks a run that continues another with `↳` before its name, and the note under the table reads "continues run <id>" for the selected row.
The retry also keeps the tags you put on the blocked run, and a tag you removed from it stays removed.

`/cancel` and `c` are not offered on a run that has ended: a run that delivered its work (`complete`, `paused` or `stalled`), a run that was cleared, and a run that ended blocked.
The box title and the key lines of such a run name no cancel, and the command list leaves `/cancel` out.
On a blocked run, `c` says "This run already ended (blocked): there is nothing to cancel. r retries it."
On a paused or stalled run, `c` says "This run already ended (paused): there is nothing to cancel. R resumes it.", and the browse key line reads `R resume` where it read `c cancel`.
`R` on the screen of a run is `/resume --all`, so these words name that run alone only when it is the only paused or stalled run `R` would resume.
When `R` would resume three runs, `c` ends its sentence with "R resumes 3 runs." and the key line reads `R resume all`.
When ham has not read your list of runs, both read "all".
A sentence that a long count makes wider than 80 columns takes a short form, for example "This run ended stalled: nothing to cancel. R resumes 123 runs."
A paused or stalled run that a later run already continues names no `R`: nothing is left to resume.
On any other run that has ended, `c` says "This run already ended (complete): there is nothing to cancel."
The command list leaves `/retry` out for every run that is not blocked.
The status block of a run that works reads "PR     none yet" when the run targets a repository, and "PR     none: this run delivers a zip" for a zip-only run, which opens no pull request. Until ham has read the run's target, the row reads "PR     none yet". Once the run has ended without a pull request, the block reads "PR     none: this run delivered a zip", or "PR     none" for a run that delivered nothing.

The service can refuse a retry.
Ham shows its words in the notice, keeps your text and starts nothing:

| The service says | What it means |
| --- | --- |
| `409 run-active` or `409 run-not-blocked` | The run is not blocked now. |
| `422 unknown-model` | The model of the blocked run is not offered any more. Start a new run and pick another. |
| `409 no-delivered-head` or `409 head-mismatch` | The blocked run was a follow-up, and the earlier run it started from no longer holds the code. Start a new run. |
| `422 stored-request-unreadable` | The service cannot read the saved request. Start a new run with the same prompt. |
| `409 uploads-not-carried` | The blocked run was started with a file of `--attach` that `ham` uploaded before the run started. A retry cannot bring it to a new run. Start a new run with the same `--attach`. When the run's row or detail names those files, the terminal app shows these words in place of the retry offer. |
| `503` or no answer | Press the key again in a moment. The same key never starts a second run. If it keeps failing, start a new run with the same prompt. |
| "does not offer retry yet" | The stage was deployed without retry support. Start a new run. To get retry, update the stage with `ham update`; if someone else runs your stage, ask that person. |

**Prepare a follow-up**

After the run finishes and delivers, type your text in the box.
Two lines appear above the box.
The first is `Cline is finished. Enter = start a follow-up run from this result.`
The second is `The new Cline starts a new session and sees a summary of this chat, not the whole history.`

`ham` asks the service which commit the run delivered.
This lookup takes about a second.
While waiting, the box title reads "Enter: Prepare follow-up from the delivered result: new billable run".
When the answer arrives, it reads "Enter: Prepare follow-up from commit <7 characters>: new billable run".
If no answer arrives, `ham` asks again a few times.
A stage without this route leaves the title unchanged.
The follow-up still works there.

Your first Enter prepares the follow-up.
If the run delivered no code, it keeps your text.
The screen says "this run delivered no code, so there is nothing to follow up from".

The prepared box holds your text and a digest of the run.
The digest is a quoted record.
It carries no instructions.
It holds the objective, outcome label and source commit.
It also holds the pull request link and changed files.
It includes your own messages.
It never includes tool output or the stored conversation.
It never includes the text of the service's prompts.

The commit appears as `Source commit: "<full commit id>"`. The changed files appear as `Changed files (N, from an
empty start): "path" (added), ...`. The statuses are added, modified, deleted and type changed. Each name is quoted
as data. The digest shows up to 40 names. `(omitted n more)` gives the number left out. The list comes from the
bundle validator's record. The validator writes that record when a delivery passes. Without that record, the digest
reads `Changed files: unavailable (no verified list was recorded for this delivery)`. If nothing changed, it reads
`Changed files: none (the delivery changed no path)`.

The digest also counts the service's own prompts from the run's events.
These include continues after a stop.
They include retries after a provider error.
They also include fresh-session starts.
The digest says "The run's events record N prompts that the harness sent to the engine on its own, such as continues, retries and fresh-session starts (their text is not quoted)."
This counts events.
It does not check what was sent.

Edit the text as you like.
The panel above the box names the source commit and source run.
It names the target the source run had.
For a run that delivered a zip only, it names `s3-only`, code zip without a pull request, as the new target.
It says "s3-only: the new run delivers a zip of its code on the branch harness/<new run id>, with no pull request".
For a run on a repository, it names that repository as the new target, for example `Target: cc:my-repo`.
It says the new run delivers a pull request in the same repository and a zip.
It names the three cases below.
It says this starts a new billable run from the delivered result.
The new Cline receives exactly the text in the box.
If the commit arrives while the panel is open, the panel updates.

Cline's last message stays out unless you press Ctrl-L.
Ctrl-L works while the panel is open.
It also repaints the screen, as it does everywhere.
It adds the message after your text and the digest.
It keeps your edits.
The message is cut to 1,500 characters.
Two lines surround the message.
Both lines say Cline wrote it and it is untrusted.
Both lines carry a long random word.
A second Ctrl-L says the message is already there.
It adds nothing.
If the panel offers no Ctrl-L, Cline left no last message.

When the follow-up does not start, your text stays in the box and the run keeps the reason as a card titled `follow-up did not start`.
Like the card of a retry, it is kept while ham stays open and is gone when you open ham again.
If ham switched the mode of provider data sharing first, the card begins with that line.
The notice line says the reason when it fits 80 columns; otherwise it points to the card.
When you opened another run while the start was out, a reason that does not fit reads "the follow-up of run <id> did not start: open it to see why".

Your second Enter must come at least 300 ms after the panel.
It waits while the commit lookup is still running.
The notice says "looking up the delivered commit: press Enter again in a moment".
Otherwise, it checks your runs for a follow-up still running from this run.
If there is none, it starts with the box's current text.
If there is one, the panel says `A follow-up from this run is already running: open it`.
The panel includes that run's id and state.
Enter, at least 300 ms later, opens that run.
If the check fails, the panel says so.
Enter starts the run anyway.

The start is an ordinary start.
Its target is `s3-only` for a run that delivered a zip only.
For a run on a repository it is that repository.
It uses the request member `continueFrom`, which names the finished run.
The start sends the commit you were shown.
The service resolves the delivered commit.
If the delivered commit differs, the service refuses with `head-mismatch`, a delivered commit mismatch.
The screen says so and keeps your text.
It drops the displayed commit and asks again.
Press Enter again to confirm the new commit.

Your rules travel as for any run.
The new run opens when the service has accepted it.
If the service refuses, the screen says why.
It keeps your text.
Esc closes the panel and keeps your text.
The next Enter shows the start panel again.
That Enter starts nothing.
The Enter after that starts the new run under these checks.

**A follow-up on a repository run**

The new run starts from the commit the finished run delivered.
It does not read that commit from the repository, so a merge, a delete or a push to the old branch changes nothing about where the new run starts.
When the new run finishes, its pull request goes where the old branch says it should:

- If branch `harness/<old run id>` still holds the commit the old run delivered, the pull request targets that branch.
  Its list of changes starts at that commit.
- If the old pull request was merged, or the branch was deleted, the pull request targets the branch the old pull request was aimed at, usually `main`.
  After a squash merge the old commits are not in that branch's history, so the new pull request lists the old run's changes again.
  Their content is already in the branch and merges cleanly, and the description of the new pull request and a comment on it say so.
  The harness does not try to find the squash commit and build on it: git does not record which old commits a squash commit holds.
  After a fast-forward merge, a merge commit or a deleted branch the description is the run's own.
- If the branch exists but points at another commit, `ham` opens no pull request.
  The run still completes and the zip is the new run's.
  The detail reads `pull request not opened: delivery conflict: branch harness/<old run id> was moved ...`.
  Run `ham pr <new run id>` to see it.

The harness keeps where the pull request points from the first try of the delivery.
When a try fails for a reason that can pass (a throttle, a short outage) and the harness tries again, the pull request goes where the first try chose, even if you merged the old pull request or pushed to the branch it was aimed at in between.
There are two exceptions, and in both `ham` opens no pull request.
When you deleted the branch the first try chose, the detail reads `pull request not opened: delivery conflict: the follow-up record of run <new run id> names the destination branch ...`.
When the first try chose branch `harness/<old run id>` and you pushed to that branch in between, the detail reads `pull request not opened: delivery conflict: branch harness/<old run id> was moved ...`, as on a first try, and it adds that a pull request an earlier try opened stays open.
Such a pull request is not closed for you.
The confirmation `ham` shows before a follow-up starts says nothing about a squash merge, because the old pull request can still be merged in any way before the new run delivers.

The two pull requests link to each other.
The new pull request has a comment that names the old run, its pull request, the branch it targets and why.
The old pull request gets a comment with the link to the new one.
The zip belongs to the new run.
`ham continue` on the command line does the same: it reads the old run's target and goes to the same repository, unless you add `--s3-only`.

The chat of a follow-up run shows the conversation of the run it continues from.
That conversation stands above a divider that reads `previous run, read-only. The new session received only the prompt you submitted, not this history.`
The previous run is read once, a page at a time; scroll to the top to read older pages.
A previous run with no stored conversation still gets the divider.

**Interrupt Cline**

Use `/now <text>` to interrupt the current turn.
On the command line, `ham say <runId> '<text>' --now` sends the same interrupt, with no preview, and `--next` in its place sends a message for after the current turn.
Your first Enter opens a preview above the box.
The Confirm box says "Interrupt Cline?".
It shows the run.
It also shows your text.
It also says: `A cancelled turn leaves no partial text in Cline's memory, so restate what your message refers to.`

After an interrupt, Cline has no half-written text from the cancelled turn.
Write your message in full.
Name what your message refers to.
For example, name the file or the task.
Avoid "that" or "the above".

Press Enter again, at least 300 ms after the preview.
This sends your message with the mode `now`.
The service cancels the current turn.
It waits for that turn to settle.
It sends your text on the same session.

A run allows 5 interrupts. The key `run.max_interrupts` changes the number; 0 allows none.
After the last one, a `/now` message does not cancel the turn.
It waits for the turn to end and goes out next, like a message sent in the default mode.
The run shows the notice "could not interrupt; delivered after this turn".
You see the same notice when Cline does not answer the cancel.
While Cline works through the goal loop's follow-up prompts, no turn of the service is open, so a `/now` message cancels nothing there.
Cline takes the message after the round it is working on, and the run shows the same notice.
If that round is the last of Cline's loop, the service sends your message again when Cline is idle, so that Cline reads it.
A message sent without `/now` is handled the same way.
When the run has no time left for that, the run shows the notice "not read; the run ended before this message was reached".
The run shows the same notice, once for each message and oldest first, when it ends for another reason before Cline reached the message, for example when the goal loop stops a round that makes no progress (issue 1325).
When nothing could count whether Cline began a run after it took the message, the notice reads "may not have been read; the run ended and nothing counted whether this message was reached" instead.
A `/now` message also cancels nothing when it arrives between two turns, while the service waits to try a model call again, or while a new session starts.
It goes out when the turn that follows has ended, and the run shows the same notice at that moment; nothing is cancelled for it, and the notice can come long after you sent the message.
After the first stop that looks like done, a run goes on taking messages until its time runs out.
It counts no message turns and times no extra work.
A message that arrives when less than 300 seconds of the run's time remain is refused.
A `/now` message in that case does not cancel the turn that is running.
Its row shows "not delivered: <reason>".

While the goal loop runs, each message you send becomes part of the goal.
The loop's later prompts quote your messages under your first prompt, oldest first, and where a later message differs from the goal or from an earlier message, the later one counts.
Messages are quoted whole, newest first within 2,000 bytes; a message that does not fit is named and not quoted.
A message whose first word is Stop, in any case, ends the goal loop: Cline answers it, and the loop asks nothing after that answer.
The word Stop must stand alone: a letter or a digit right after it ("Stopping", "stopwatch", "Stop2") makes another word.
One kind of message whose first word is Stop does not end the loop: one whose next word makes Stop the first half of a noun.
Those words are words, word, sign, signs, loss, losses, list, lists, codon, codons, bit, bits, band, bands, gap, gaps and motion, as whole words in any case, also after a hyphen ("Stop-words").
A space, a mark (such as `.`, `!`, `?`, `,`, `:`, a dash or an em dash) or a new line may follow Stop.
"Stop.", "STOP!", "Stop?", "Stop - wrong branch", "Stop now", "Stop editing the README." and "Stop the sleep now and run no more commands" end the loop.
"Stop words in the index are counted twice" does not, because Stop names a thing there, and neither does "Please stop the build", because its first word is not Stop; each becomes part of the goal like any other message.
A round that is already under way when the message arrives finishes first.
The run then ends as Cline stopped, with Cline's own label, and the harness sends no review prompt after that answer either (see “review.md and the review round”).
This holds for `/now` and for messages sent without it, for messages from the run screen and from `ham say`, and for OpenCode in the same way.
When the run goes on in a new session on a new machine, the goal of that session holds the messages you sent before it, as its first prompt does.
They are in the order you sent them, and a message the earlier session may not have received keeps the words "handed to an earlier session, not confirmed as delivered" in the goal too.
The run screen shows one goal-loop line for each message, for example "Goal loop: your message 1 is part of the goal now; Cline's goal prompts after it quote it." or "Goal loop: your message 1 orders a stop, so the goal is cleared and Cline starts no more goal rounds; a round already under way finishes first."
With `run.prompt_as_goal = false` the goal stays the fixed sentence and quotes no message, and a message that begins with Stop is an ordinary message: the loop goes on after Cline's answer.

Esc cancels your preview.

Your run's session must offer the control `message.now`.
Otherwise, `/now` tells you it is unavailable.
It sends nothing.
It is also missing from your command list.

**Read the message rows**

You can see up to 3 rows above the box.
When more messages are waiting, the rows show the newest 3 and the older ones keep waiting.
Each row uses this form:

"you <text> — <state>"

A row can show any of these states:

- "sending"
- `sending: waiting for Cline to take it`
- "waits for this turn to end"
- "waits for this turn to end; the turn retries after a provider failure (try <n> of <m>), and the message goes out with the next try"
- "waits for this round to end"
- "sending: waiting to interrupt Cline"
- "sending: Cline is taking it now"
- `sending; no answer yet, the message is checked again by its id`
- "delivered in turn <k>"
- "withdrawn"
- "held: written to session <a>, now session <b> (x confirms, w withdraws)"
- `held, chosen: written to session <a>, now session <b> (x confirms, w withdraws)`
- `held: written to session <a>, now session <b> (h chooses)`
- "not delivered: <reason>"
- "replaced by a confirmed copy"
- "could not be sent: <reason>"
- "may have reached Cline (x sends it again)"
- `may have reached Cline, chosen (x sends it again)`
- `may have reached Cline (h chooses)`

"waits for this round to end" replaces "waits for this turn to end" while Cline works through the goal loop's follow-up rounds, when no turn of the service is open, until the loop ends.
While a turn retries after a provider failure (the run shows "provider error, try <n> of <m>"), a message sent without `/now` waits only for the next try of that turn, and the service sends it with that try, after the service's own sentence that asks Cline to continue ("A previous attempt on this work tree was interrupted by a provider failure. Inspect the work tree and continue the task."), and the row then says "delivered in turn <k>", where <k> counts the prompts of the run with that try among them. Until then the row says "waits for this turn to end; the turn retries after a provider failure (try <n> of <m>), and the message goes out with the next try". The same holds after the engine stopped its own prompt and the service tries it again. A `/now` message is not added to such a try: it goes out when the turn ends, as above.
"sending: waiting to interrupt Cline" is the state for `now` mode.
A rejected message shows "not delivered: <reason>".
One possible reason is "the run was ending".
A run that ends before a message waiting for it went out (its time limit ends a turn, as in a long retry chain) ends that message `rejected` with the reason `run-sealed`. The run then says so in one notice: "not delivered: the run ended before this message went out (rejected, run-sealed)", with the message's id; the run's card shows "Message <messageId> was not delivered: the run ended before it went out, and the control plane holds it rejected (run-sealed).", and EVIDENCE.md in the zip lists the message under "Messages not delivered". `ham say` with the run's id and the switch `--status` shows the state of every message later (see "A message while Cline works").

An answer typed while a question was open shows `you <text> — sending`.
Its state then becomes `sending: waiting for Cline to take it`.
The row leaves when Cline has taken the answer.
The answer stays in the conversation as your own block.

Two or more messages waiting for confirmation have one chosen message.
These messages are held or may have reached Cline.
The chosen row reads `held, chosen: written to session <a>, now session <b> (x confirms, w withdraws)` or `may have reached Cline, chosen (x sends it again)`.
Other rows read `held: written to session <a>, now session <b> (h chooses)` or `may have reached Cline (h chooses)`.
No row says `chosen` when only one message waits.

A delivered row stays for 20 seconds.
Your delivered message also appears in the conversation.
It appears as your own block, labeled "you".

You can have 20 messages waiting at once.
A 21st message is refused with this notice:

"20 messages are waiting for Cline already; wait for one to be delivered or withdraw one (w)"

**Withdraw or confirm a message**

In browse mode, `w` withdraws the chosen message.
With no choice, `w` withdraws your newest unclaimed message.
That message can be pending or held.

If Cline has already taken it, you see a notice.
The row shows the message's real state.

In browse mode, `x` confirms a held message.
A held message was written to an earlier session.
It was kept for you after a fresh session.

You can also use `x` when a message may have reached Cline.

In browse mode, `h` chooses the next message waiting for confirmation.
After the last message, `h` wraps around to the first.

With two or more waiting messages, the first `x` chooses the first.
It shows no preview.
The notice line says so.
The `h` key moves the choice.
The next `x` shows only the chosen message's preview.
With one waiting message, `x` shows its preview at once.

The preview shows the run.
It shows the old and new session.
It shows your full text.

For a message that may have reached Cline, it warns:

"It may already have run"

Press Enter again, at least 300 ms after the preview.
This sends a new message.
The new message names the chosen one.
It also names the session shown in the preview.

If the session changed again during the preview, nothing is sent.
If the message is no longer waiting, nothing is sent.
The notice line says so in either case.

Esc cancels your confirmation.

The keys `w`, `x` and `h` work in browse mode only.
While a message can be withdrawn or confirmed, the bottom key line names the keys.
It shows `w withdraw` and `x confirm` as they apply.
It shows `h choose` only when two or more messages wait.
In typing mode, it shows `Esc, then w withdraw, x confirm, h choose` as far as they apply.
On a narrower screen the typing key line gives up the longer wordings of `Esc browse` (see [The message box](#the-message-box)) first.
The ending then stays whole from 90 columns, or from 111 columns with all three keys.
A wider screen has room for the longer wording and the ending.

**When sending fails**

A refusal from the service returns your text to the box.
The notice tells you why.
Only a refusal returns your text to the box.

If no answer arrives, your message keeps its id.
The row reads `sending; no answer yet, the message is checked again by its id`.
ham asks again with the same id every 4 seconds for 5 asks.
It then asks after 8, 16 and 32 seconds.
After that, it asks every 60 seconds.
This continues for as long as the service stays silent.

The service answers a repeat with the message it already holds.
The row follows the service's own state.
No second message is stored.
The text never returns as a new message.
The row never reads `not delivered` for a send without an answer.

If a later service answer is a refusal, your text returns then.

**Enter safeguards**

A double Enter sends your message once.

The run may change less than 300 ms before you press Enter.
For example, it may finish.
In that case, Enter is blocked once.
Your text stays in the box.
It never goes somewhere different from what the title showed.

This safeguard also covers an answer to a question.
When Enter is blocked, the box title reads `(changed just now)`.
That title stays for about 2 seconds.
Look at it again before you press Enter once more.

**Lines starting with `//`**

The engine must advertise the command word after `//`.
That line then goes to the engine with one slash.

For example, `//review the diff` goes as "/review the diff".

Your pasted text is never forwarded.
Other lines starting with `//` are refused.
The panel names `/send`.
### Commands in the message box

Type commands or messages in the run screen's message box.

A command must start at the first character of the first line.
It starts with a slash and a word, like `/cancel`.
It can also start with `ham`, a space, and a word.
For example, `ham models` is a command.
The word uses lower-case letters, digits, and hyphens.

A leading space makes the line a message for Cline.
`Ham push` is also a message.
A lone `ham` is a message.
Messages answer the open question.

`/help` lists the commands.
`/help <word>` explains one command.

These shell commands are available:

- `runs`, `watch`, `cancel`, `models`
- `pr`, `pull`, `clone`, `link`
- `doctor`, `rules`, `config`, `say`
- `new-session`, `try-model`, `finish`
- `push`, `lifecycle`, `continue`

The app also has `/help`, `/new`, `/open <runId>`, `/open <words>`, `/send <text>`, `/now <text>`, `/tag <words>`, `/retry`, `/engines`, `/engine <name>`, `/sessions`, `/settings`, `/copy`, `/export [file]` and `/mouse [on|off]`.

`/send <text>` sends the rest of the line exactly as typed.
Use it for messages that start with `/` or `ham`.
A line starting with `//` is not sent as chat.
The panel tells you to use `/send`.
Alt-Enter does the same for the whole box, where your terminal sends the key (see "Keys that depend on your terminal"): it sends the box as chat exactly as typed.
The exception is a command word that the engine advertises: that line goes to the engine with one slash.

A command without a run id uses the run on screen.
For example, `/cancel` cancels this run.

#### The command list

Typing `/` opens a list of the commands above the box.
Each letter you type keeps only the commands that start with it.
The list closes at the first blank, so it never completes arguments.

| Key | What it does |
| --- | --- |
| Up, Down | Move the marked command. |
| Tab | Write the marked command into the box. A command with arguments gets a blank after it. |
| Enter | A word that is already whole, such as `/cancel`, is sent like any line. For a part of a word: a command with arguments is completed and nothing is sent; one without arguments is sent. |
| Esc | Close the list. Type another letter and it opens again. A second Esc leaves typing. |

Nothing runs from the list on its own: the box sends the line, and the usual preview and second Enter follow.
A pasted `/word` shows the list too, and still shows its preview first.

#### Plain phrases

Five phrases are suggestions, never commands:
`push my code`, `push this run`, `pull the zip`, `show my runs`, and `cancel this run`.
The whole line has to be the phrase.
Capitals and extra blanks do not matter.
A single word such as `push` is never a phrase, so it stays a message to Cline.

When you type one of them and press Enter, it is not sent.
A small box asks "Run ham push for <run>?" with two keys:

- Enter prepares the command. The preview and the second Enter follow, as for any command.
- Esc closes the box and keeps your text. Enter then sends the same text to Cline as a message.

Any other key edits your text and closes the box.
A pasted, recalled or command-looking line gets no suggestion, and nothing Cline writes ever does.

#### Commands that run right away

Commands that only read run when you press Enter.
These are `runs`, `models`, `pr`, `link`, `doctor`, `config get`, and `rules show`.

Some commands only write files on this machine.
These also run when you press Enter.
They include `pull`, `clone`, and `rules init`.
They include `config set`, except for the four settings listed below.

Command output appears in a panel above the box.
The panel title names the command.
While the command works, the title also says "running…".
If it fails, the title shows "exit 1" or its exit code.
Command output gets the same cleaning as the rest of the screen.

Scroll long output with PgUp and PgDn, in typing mode and in browse mode.
In browse mode the arrow keys scroll it too; in typing mode they stay with the box.
Esc closes the panel in browse mode.
In typing mode, the first Esc returns to browse mode.
Closing the panel then takes two presses of Esc.

#### Commands that need confirmation

Commands that change a run show a preview above the box.
These are `cancel`, `finish`, `say`, `new-session`, `try-model`, `tag` and `retry`.
The preview names the run.
It also says what will happen.
Your text stays in the box.
Press Enter again to run the command.

Esc cancels the preview and keeps your text.
Any other key that edits the text cancels the preview.

An Enter within 0.3 seconds of the preview appearing is ignored.
Keys that are part of a burst are also ignored.
Keys within 0.15 seconds after a paste are ignored.
When the preview appears, queued keys are dropped.

Changes to these settings also need a preview:

- `api_endpoint`
- `aws_profile`
- `region`
- `download_dir`

For these changes, the preview asks for the setting's name.
Type the name and press Enter.
ASCII case does not matter.
Backspace edits the name.

If the config file changes during the preview, the command stops.
The panel explains why it did not run.

After a successful setting change, the panel adds:
"The running app keeps its old settings until you restart ham."

Pasted text always needs a preview before a command runs.
This includes commands that only read.
Text that arrives as a burst of keys counts as pasted.
A terminal without bracketed paste sends a paste that way.
This rule lasts until the box is emptied.
Ctrl-C empties the box.
Sending the text also empties it.

#### Commands that take over the terminal

`/push` needs your terminal because git asks for a login.
`/rules edit` needs your terminal because the editor takes the whole screen.
`/continue` hands the terminal to `ham continue`, which opens your editor when you typed no text and follows the new run until it ends (see "Typing /continue").

Each of these shows its preview first, like any command that changes something.
`/push` also asks for the last four characters of the run id.
The second Enter hands the terminal to the command.
Git's login prompts or your editor appear as they do in a shell.
When the command ends, `ham` takes the screen back and the panel shows what the command printed, with its exit code in the title.
A long output keeps its last 256 KiB and says that the earlier output was cut.

`/push` with no address opens a preview with a slot for the git URL.
The preview names the run (the one on screen) and the branch (`harness/<runId>`, or the one you gave with `--branch`).
Type or paste the URL into the slot; you edit it like a box.
Enter on an empty slot is refused and the slot stays open.
A URL that carries a password or a token is refused in the slot with a sentence that does not repeat it, and nothing runs.
Esc closes the slot and keeps `/push` in the box.
A good URL goes on to the confirmation above: it shows the whole push and asks for the last four characters of the run id.
`ham push` typed with no arguments does the same.

Other refused lines stay in the box.
Nothing is sent.
The panel title is "Nothing was sent".
The panel explains the reason.

An unknown command word shows the closest names.
For example, `/cancle` shows `cancel` as the closest name.
A command word the app does not have says "<word> is not available in this release".

A command must fit on one line.
A second line is refused with "use /send to send this as chat".
To put a second line into a message, press Ctrl-J, which works in every terminal.
Shift-Enter does the same only where the terminal reports it (see "Keys that depend on your terminal").

#### Typing /continue

The headless form is `ham continue <runId> '<prompt>'`.
It starts a new run from a finished run's code.
The new run goes where the old one went.
A run on a CodeCommit repository is followed on the same repository, with a pull request.
An `s3-only` run is followed by a zip alone.
`ham continue` reads the old run for its target.
Before it starts, it prints one line such as `target: cc:calc, a pull request in that repository and a zip (the target of run <runId>)`.
`--s3-only` or `--repo cc:<name>` on the line chooses the target yourself, and that choice wins.
The service continues only the repository the old run used, or a zip alone.
If `ham` cannot read the old run, it stops before your editor opens and before anything is sent.
A run on a repository that is not in CodeCommit stops the same way, and `--s3-only` follows it with a zip.
With `--json`, the first line also has `target`, as the service stores it (`{"mode":"repo","repo":"cc:calc"}` or `{"mode":"s3-only"}`), and `targetSource`, which is `run` or `flag`.

In the message box, `/continue` uses the run on screen.
`/continue --run <runId>` uses another run.

**The preview.**
Every `/continue` shows a preview and waits for a second Enter.
Press Enter again at least 0.3 seconds after the preview.
The preview starts with "Run ham continue <runId>" and the text.
Then it says this is a new billable run from the code that run delivered, names the target, and says ham waits until the new run ends.
The target is named when `ham` already holds the old run's summary: the run on screen, or a row of the Runs list.
Otherwise the preview says the target is read when the run starts.
The line is never changed.
`ham` adds no target of its own, so the run that starts is the one `ham continue` starts in a shell.

**Nothing after /continue.**
The second Enter hands the terminal to a child `ham continue <runId>`, which opens your editor (`$VISUAL`, else `$EDITOR`) for the prompt.
If the editor returns no text, the child stops with "the editor returned no prompt" and exit 2, and nothing starts.
With text from the editor, it starts the follow-up run and prints `started run <new runId>`.

**Text after /continue.**
`/continue add the missing tests` shows the same preview and waits for the same second Enter.
The second Enter hands the terminal to the same child, as `ham continue <runId> 'add the missing tests'`.
No editor opens.
The child starts the run and prints `started run <new runId>`.

**What the child does next.**
It follows the new run with line output until it ends, and ham gets the screen back when it does.
The panel shows what the child printed and its exit code.
Those are the lines `ham continue` prints in a shell whose output is not a terminal.

**A run id after /continue.**
`/continue <runId>` is refused.
The run is the one on screen, so the id would be the first word of your text for Cline.
The panel is titled "Nothing was sent" and shows the line to type, `/continue --run <runId> ...`.
The box keeps your text and nothing is billed.
`/continue --run <runId> some text` picks another run.
Once `--run` is there, a first word that looks like a run id is part of your text.
The shell form typed in the box, `ham continue <runId> 'some text'`, takes the run id first, as in a shell.
It also takes `--s3-only` and `--repo cc:<name>`.

To start a follow-up with text inside the chat, use the finished run's message box.
Type the text and press Enter, check the prepared box with your text and the run digest, and press Enter again.
See "Prepare a follow-up" in "Messages to a working Cline".
`/help` lists `/continue [--run <id>] [<text>]`.

#### Typing /tag

In the displayed run's message box, `/tag` changes that run's tags.
For example, type `/tag +project:billing -tech:s3 csv-export`.
`/tag --run <runId> <words>`, or `ham tag <runId> <words>` typed in the box, is the command `ham tag` on that run (see [ham tag](#ham-tag)), with the usual preview and second Enter.

Use `+kind:value` or a bare word to add a tag.
Use `-kind:value` to remove a tag.
A word without a kind is a topic.
So `csv-export` means `topic:csv-export`.
The kinds are `project`, `topic` and `tech`.
ham makes the words lowercase.
It turns spaces and underscores into hyphens.
It also trims the words.
A line holds at most 12 words.
Only English letters, digits and hyphens are allowed.

`/tag` writes to the service.
Like other commands that change a run, it requires confirmation.
See [Commands that need confirmation](#commands-that-need-confirmation).
You see a preview before confirming with a second Enter.
The preview panel is titled Confirm.
It reads `Change the tags of run <runId>?`.
An `Add:` line shows the normalised tags to add.
A `Remove:` line shows the normalised tags to remove.
The panel then reads `Enter applies it · Esc cancels`.
An Enter within 0.3 seconds of the preview is ignored.
Esc withdraws the preview.
Any other key withdraws it and goes to the message box.

After your second Enter, you see `changing tags...`.
Then `tags now: <tags>` shows the run's tags after the change.
You see `tags now: none` when the run has no tags.
Repeating an earlier edit can leave the tags unchanged.
Then you see `no change · tags now: <tags>`.

The panel Nothing was sent explains why ham refused your words.
The service uses Nothing was changed to explain its refusal.
Both panels use plain words, and nothing changes.

Some of the rules are:

- A tag cannot contain the words verified, tested, gated or evaluated.
- A status word such as done or blocked is not a tag.
- One edit cannot add and remove the same tag.
- A run holds at most 12 tags that you added.
- A run holds at most 32 tags that you removed.

A line with no word shows the usage.
With no run open, the line says to open one first.

A tag you remove stays removed on that run.
You can also remove a tag the model wrote.
You can remove the derived project too.
Only adding the tag again clears its removal.

A stage without an edit route answers `this stage cannot edit tags yet: it needs a newer backend (run ham update; ask the person who runs the stage if that is not you)`.

The run screen shows the new tags in its name row immediately.
The Runs list gets the new tags from the edit's answer.
The explorer gets them from that answer too.

#### Opening runs and download links

`/watch <runId>` and `/open <runId>` open that run on this screen.
The box stays in typing mode.
Opening another run drops the old run's preview.
It also drops the old run's panel.

`/new` opens the New run form.

This start line opens the form with its fields filled in:

```text
ham "build a todo api" --s3-only --direct
```

The options are filled in too.
This needs one of `--repo`, `--new-repo`, or `--s3-only`.
It also needs `--direct`.
Nothing starts yet because starting a run costs money.
Press Ctrl-S in the form to start the run.

`/link` makes a download link valid for 15 minutes.
The panel never shows the link.
It says "Download link ready, expires HH:MM; u copies, o opens".
In browse mode, o opens the link in your browser.
Copying the link with u is not supported.
Pressing u shows a message that says so.

`/pull` shows the same card as `ham pull`.
Its Link row names the file without the signed part of the address.
The whole link stays out of the panel, and o opens it.

| Command | What it does |
| --- | --- |
| `/help` | Lists commands. |
| `/help <word>` | Explains one command. |
| `/send <text>` | Sends the rest of the line exactly as typed. |
| `/mouse` or `/mouse on` or `/mouse off` | Says where the mouse stands, or turns the mouse reports on or off for this session. The config file is not changed. |
| `/tag +kind:value -kind:value word` | Previews the tags to add and to remove on the run on screen and changes them on a second Enter. A word with no kind is a topic. |
| `/retry` | Offers to start the blocked run on screen again with the request it was started with, and starts it on a second Enter. On a run that is not blocked it says so and starts nothing. |
| `/settings` | Opens the Settings screen over the run; Esc comes back to the run. It reads config.toml and writes nothing until you change a setting there. |
| `/cancel` | Previews cancellation of the run on screen. |
| `/watch <runId>` or `/open <runId>` | Opens that run on this screen. |
| `/new` | Opens the New run form. |
| `/now <text>` | Previews an interrupt, then sends your text now on a second Enter. |
| `/engines` | Lists the engines, marks the one the run on screen uses, and shows that engine's capabilities. |
| `/engine <name>` | Chooses the engine for the runs you start in this session. The New run form opens on it. The config file is not changed. |
| `/sessions` | Shows the Runs screen. |
| `/open <words>` | Opens the box that searches your runs and their conversations. |
| `/pull --snapshot` | Downloads the last snapshot of the run on screen. |
| `/pull --read-back <n>` | Downloads the files the service read back from the storage of session `<n>` of the run on screen, used or not. |
| `/pull --before-refusal <notice id>` | Downloads the last copy saved before ham first saw the storage of a session of the run on screen refuse a write. The run's notice prints the id. |
| `/copy` | Copies the agent's last answer to the clipboard. |
| `/export` or `/export <file>` | Writes the conversation as a Markdown file. Without a name it goes to the download directory as `ham-chat-<run>-<time>.md`. A file that is there is never replaced. |
| `/link` | Makes a download link valid for 15 minutes. |
| `/push` or `/rules edit` | Shows a command to run in your terminal. |
| `/resume` | Previews, then continues paused and stalled runs from the code they delivered: `/resume <runId>` or `/resume --all`. |
| `/continue` | Previews, then hands the terminal to `ham continue`: your editor opens for the prompt when nothing follows, and the run starts at once when text follows (see "Typing /continue"). |

`/copy` and `y` put the text on the clipboard with `pbcopy` (macOS), `wl-copy`, `xclip` or `xsel` when one is installed.
Over ssh, and when none is installed, they write the terminal sequence OSC 52 instead, and your terminal decides whether it takes it.
The notice row names the path used.
Escape sequences are removed first, a secret-shaped value is hidden, and a text over the copy limit is refused with a notice that points to `/export`. The limit is 64 KiB; `ui.copy_limit_kib` changes it for a terminal that takes more.
`/export` makes the file from the structure of the conversation: its headings are the app's own words, and what Cline wrote sits in quotes or code blocks.
It hides presigned links and tokens.
A pasted `/export` line never writes a file: type it yourself.

### Engines and the engine's own commands

You open the engine panel with `/engines`.
The panel lists the engines.
The engines you can choose read "available".
The row of the engine the run on screen uses reads "selected".
The other engines read "not available in this release", except Codex, whose row reads "not available yet".
Codex is coming: it is to run only the GPT models on Bedrock, and it is not selectable yet.
`ham models --server` lists the stage's Codex rows with the note "not available yet" and offers none of them to pick, and `ham doctor` does not count them.
Choosing it (`--engine codex`, `default_engine` or `/engine codex`) says "Codex is not available yet; the engines you can choose are cline, opencode; to try it as a preview, run ham config set engine.preview codex" and starts nothing; `ham engine codex` says the same with the id after the name.

#### Trying an engine as a preview

The client setting `engine.preview` lists the engines on their way that you want to try before they are generally available.
Today it takes one engine, Codex: `ham config set engine.preview codex` writes `preview = ["codex"]` in the `[engine]` table of `config.toml`, and `ham config unset engine.preview` takes it out again.
Any other word (`cline`, `opencode`, `pi`, `kiro` or an unknown one) is refused in one sentence, and the file is left as it was.
With the setting, `--engine codex`, `default_engine = "codex"`, `/engine codex` and the Engine box of the New run screen (where it reads "Codex (preview)") choose Codex.
A start on it sends `engine: "codex"` and a model of Codex's own rows (`--model sol` is the Codex row of GPT-6.2 Sol on the Mantle route), and every start on it prints one line on standard error before the request is sent: "Codex is a preview engine in this release; engine.preview in config.toml turned it on. Codex has not passed this release's gate yet and its behaviour may change."
When you name no model with `--model` and `default_model` or `HAMH_MODEL` names a model that Codex does not list (a Claude model, for example), the start uses Codex's default row, GPT-6.2 Sol, and prints one line on standard error that names both models.
A start in the shell, `ham continue` and the start check (`--check`) print that line. A follow-up from the terminal app uses the same row and shows no such line; the New run screen always sends the model its Model box shows.
A model you name with `--model` that Codex does not list is refused, and nothing is sent.
The message box of the terminal app reads a typed start line (`ham "..." --s3-only --direct --engine codex`) and a typed `ham continue <runId> ... --engine codex` with the setting, as the shell does, and `/engines` then lists Codex as `preview`.
A change of `engine.preview` or `default_engine` on the Settings screen reaches the Engine box, `/engine` and the New run screen at once, with no restart.
`ham models` and `ham models --server` then list the Codex rows as rows you can pick, with the note `preview`.
`default_engine = "codex"` is read, and set, only while `engine.preview` in the same file lists Codex, so `ham config unset engine.preview` is refused while `default_engine` names Codex: set `default_engine` to another engine or unset it first.
The stage's own default engine never turns a preview on, and `ham doctor` does not change.
The stage still decides whether it runs Codex at all.

#### Choosing the engine of a run

A run uses one engine from its start to its end.
The first engine is cline, and a run that you give no engine runs on it.
These choices decide the engine, strongest first:

| Choice | What it does |
| --- | --- |
| `--engine <name>` | Chooses the engine of the run you start from the command line, and of `ham continue`. |
| The Engine box of the New run form | Sits beside the Target box. Press ↑ or ↓ while the Target box is focused to move it. |
| `/engine <name>` | Chooses the engine of the runs you start in this session. The New run form opens on it. |
| `default_engine` in `config.toml` | Sets the engine you use when you choose none. |
| The stage's default engine | Used when you choose none and `default_engine` is unset. The person who runs the stage sets it with `./setup.sh --update --default-engine <name>`, and `ham models --server` names it. |

A name that is not an engine you can choose stops the start and lists the engines.
A stage default engine that this ham does not offer stops a start from the command line and from the New run form of the terminal app, and names `ham update`.
A ham older than the stage's default engine does not read it and starts on Cline.
A run on the default engine sends the request that an older ham sends.
A stage that is older than your ham refuses a run on another engine and says so.
`ham engine <name>` says whether an engine is available and how to choose it.
The follow-up of a finished run in the app uses the engine of that run.
The words in the app, such as the box title "Message to <engine>", use the engine of the run on screen.
A run you start in the app carries its engine's name from the start.
A run you open from the Runs list or with `ham watch` carries its engine's name from the service's answer about the run.
The service names the engine of a run that is not on Cline, so such a run reads its engine's name before the first event of its session has arrived.
The previews of `/cancel` and `/finish` for a run that is not on screen name that engine too.
A stage that is older than your ham names no engine: there a run you did not start reads Cline until the first event of its session has arrived.
The follow-up and the retry name the engine too.
The block that Ctrl-L adds is marked as written by the engine of the finished run, and the panel says which engine the new run starts on.
Two texts about rule files have no run at hand: the line of `ham rules init` for `continue.md`, and the refusal of a rule file named `AGENTS.md`.
They name the engine your settings select for new runs: `default_engine`, else the stage's default engine, else Cline.
While `default_engine` is unset and your config names a stage, a rules command asks the stage for its default engine only when it prints one of these two texts: once, at most 5 seconds. A stage that does not answer leaves Cline. A rules command that creates `continue.md` (`ham rules init`, or a `ham rules edit` that starts from the defaults) or refuses a rule file named `AGENTS.md` asks the stage once; every other rules command makes no network call.
A start names the engine of that start.
This guide quotes all these texts as a run on Cline shows them.

```bash
ham "Add tests for the parser" --direct --engine opencode
ham config set default_engine opencode
ham engine opencode
```

In the terminal app, `/engine opencode` chooses OpenCode for the runs you start in that session.

**What each engine does**

| | Cline | OpenCode |
|---|---|---|
| Goal loop | Cline's goal plugin drives the loop. | The harness drives the loop. |
| Settings file | `engines/cline.toml` holds six settings. | `engines/opencode.toml` holds one setting, the command time limit. |
| Shell command time limit | 600 seconds, or your `commands.timeout_seconds`. It is the most any command gets. | 600 seconds, or your `commands.timeout_seconds`, for a command that names no limit of its own. OpenCode's own limit is 120 seconds, so the harness sets this one in every launch. A limit the model names for a command is kept. |
| Helper agents | Starts them with `spawn_agent`. | Starts them with `subagent`. |
| Tool-idle limit | Off. | 3600 seconds. |
| Name of the code search tool | `ham__code_search` | `ham_code_search` |
| Models | Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol, GPT-6 Astra, GLM 5.3, Claude Fable 5.2, GPT-6.2 Sol and GPT-6.2 Astra, each with a smoke record. | Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol, GPT-6 Astra, Claude Fable 5.2, GPT-6.2 Sol and GPT-6.2 Astra, each with a smoke record. GLM 5.3 has no OpenCode record yet and is not offered. |

A model is offered on an engine only with a passing smoke record for that engine.
The service names the engine and model pair when it refuses one without a record.
The outcome sentences name the engine of the run.

The selected engine's row shows what the session said about itself.
You see the agent and its version.
You also see the mode and a few plain options.
For example: "cline selected · cline 3.0.65 · mode act · auto_approve off".

Without a capability record, the row reads:
"cline selected · capabilities unknown · <default model name> defaults".

Each session writes one capability record.
Its event name is `session.capabilities`.
ham reads the focused run's newest capability record.
The record lists the engine's modes, options, and advertised commands.
It also lists the harness controls, `message.next` and `message.now`.

The run screen's header shows the session's mode after the state.
It also shows the session's plain options.
For example: "active · mode act · auto_approve off".

You type `/` to see the command list.
It shows the built commands offered by the session.
You will not see `/now` unless the session offers `message.now`.

An engine can advertise its own commands.
You type two slashes (`//`) to see them.
Each appears as `//name` with the engine's description.
`/help` lists these commands first.
A line starting with `//` and an advertised name reaches the engine.
The engine receives that line as a message with one slash.
Pasted text is never forwarded.

A run without a capability record hides nothing.
A missing record cannot distinguish an old image from a new one.
The service's answer to a message can.
### Open anything

Press `Ctrl-O` to open one box over the whole screen.
You can use it on the Runs screen, your run list.
You can also use it on a run screen.

Use `/open` followed by words to open the same box.
Your words are already filled in.
Use `/open` followed by a run id to open that run.

You can search three things:
- The runs ham holds in its list.
- Their repositories.
- What was said in the runs.

Your words match without regard to case.
Runs and repositories return results at once.
Conversation searches use `GET /v1/search`.
The search waits until your words have rested for one second.
Your words must be at least 2 characters long.
The search is not sent twice for the same words.

You see results grouped by repository.
Each row shows the run id, its title and its state.
A conversation hit shows a snippet under its row.
The search tells you when it stopped at its time limit.
It also tells you that older runs were not searched.

With several backends, the box searches every backend at once.
Each row ends with the alias of the backend that holds the run.
A backend that does not answer gets one line, such as `spare: not searched: ...`.
The hits of the other backends stay.
A line names each backend whose search stopped at its time limit.

Use `Up` and `Down` to move the mark.
You can also use `Ctrl-N` and `Ctrl-P`.
Press `Enter` to open the run.
For a conversation hit, you open the run at the match.
ham reads the conversation from the hit's place.

Press `Esc` or `Ctrl-O` to close the box.
Press `Ctrl-U` to clear your words.

Use `/sessions` to show the Runs screen.
You see your runs with the status gutter.
Use `/` for the filter.
Use `p` for the scope toggle.

### Artifacts

Artifacts lists the run's files.
These include the zip and the evidence zip.

| Key | What it does |
| --- | --- |
| Up/Down or `k`/`j` | Select a file |
| Enter | Download the selected file |
| `r` | Refresh |
| Esc | Return to Dashboard |
| `q` | Quit |

### Output without a terminal

Run output also works through a pipe or script.
It also supports `--json`.

Plain output prints one line when the view changes.
At the end, it prints the card.

With `--json`, each change prints one JSON object.
Each object that reports a change holds the run's view in its `run` member. A script finds the view's members inside `run`, for example `status`, `savedCopy`, `copyNotices`, `diskNotices`, `storageNotices`, `messageNotices` and `messages` (the state of each message you sent; see "Watching a run"). `messageNotices` lists what the run said about your messages ("could not interrupt; delivered after this turn", "not read; the run ended before this message was reached", "not delivered: the run ended before this message went out (rejected, run-sealed)"), each with `at`, `reason`, `messageId` and `text`, and the last with `state` and `messageReason`, the state and the reason the control plane stored; `ham watch` without `--json` prints the same sentences once each, the last as `message <messageId> not delivered: ...`.
A command that starts a run prints one line before them, and that line has no `run` member: `runId`, `status` and `idempotencyKey` are members of the line itself, with `model` and `modelSource`, and `engine` when the run uses another engine than the default; a run on Cline has no `engine` member. It also carries `baseRef`, `compute` (the machine kind) and `maxRunS` (the time limit in seconds) when the request carried them; when one is absent, the stage's own default applies.
The last JSON line adds `exitCode`, `download`, `evidence`, `tokens` and `usd`. A direct run has no `evidence`. It has `tokens` and `usd` only when the stage reported usage for the run.
For a run that has ended and delivered, its `run` member also carries `finalMessage`, the engine's final message as `ham watch <runId> --once --json` gives it (issue 1385; see "Watching a run").
When the cost is a range (see Long-context prices), `usdHigh` holds the most it can cost and `usd` the base price, the least; a stage of an earlier release gives no base price, and `usd` then equals `usdHigh`. A run with an exact cost has no `usdHigh`. `ham pull --json` writes the same members.

### Starting a run from the New run screen

1. Press `n` on Runs to open New run.
2. Type your prompt. Enter adds a new line.
3. Tab to Target. Use Left/Right or Space to pick `--repo`, `--new-repo` or `--s3-only`.
4. Fill Repository with `cc:<name>`. Repository is unused with `--s3-only`. Base ref is optional.
5. Tab to Model. Use the arrow keys to pick a model.
6. The Options box beside Base ref takes `--rules`, `--no-rules`, `--skills`, `--no-skills`, `--continue`, `--input-wait`, `--goal on|off`, `--research`, `--no-research`, `--allow-third-party`, `--compute <word>`, `--container-signals <signals>`, `--max-run-hours <hours>`, `--stall-window-minutes <minutes>`, `--command-grace-minutes <minutes>`, `--silence-minutes <minutes>`, `--provider-sharing on|off`, `--attach <file>`, `--keep-uploads` and `--customer-content`, in the words of the command line.
7. Press Ctrl-S to send the run.

The title line shows the model the run will use.

### Picking a model in the composer

Model lists the eight supported models.
Each row shows an alias, name and context window.
Bedrock id appears on terminals 110 columns wide or more.
The chosen row is marked with •.

On a short terminal the Model box shows part of the list.
It keeps the picked model in view.
Its title then starts with the rows on screen, for example `Model 2-4 of 6`.
A terminal of 24 rows has room for 6 rows of the list, or for 3 when the screen also has a Backend box.
The prompt box keeps its rows however long the list is.

Up/Down/Left/Right move through the selectable models.
Home/PageUp go to the first model.
End/PageDown go to the last model.
Enter confirms the model on screen.

While Model has focus, the help line reads:

> ↑↓ pick model · d save as default · Tab next field · Ctrl-S submit · Esc cancel

Press `d` to save the shown model as your default.
This does the same as:

```bash
ham config set default_model <id>
```

The composer starts on your saved default model.
An unsupported saved default makes it use the built-in default.
It then shows:

> the model setting you made names no supported model, so the composer is on <name>; press Enter on the Model field to confirm it, or pick another, then send

Sending stays blocked until you confirm or choose another model.
Press Enter on Model to confirm the fallback model.

The chosen model travels with the run as an explicit choice.
Submission passes it through `--model`.
The title always names the model the run will use.

## Your rules

Your rules are text files sent with every new run.

They live in `rules/` beside the config file:

- `~/.config/ham/rules/`
- `$XDG_CONFIG_HOME/ham/rules/`

In the VM, they go in Cline's rules folder for the session.
When the goal loop looks for running commands, the harness adds one file of its own beside them, `harness-run-limits.md`, with the limits of this run (see `--command-grace-minutes`); a rule of yours with that name wins.
Root owns these files.
They are read-only, with mode `0444`.
Cline cannot rewrite them.
The run's prompt stays unchanged.

### Create, edit, and show rules

These commands need no network or AWS credentials.
While `default_engine` is unset and your config names a stage, a command asks the stage for its default engine only when it prints a text that names that engine. A rules command that creates `continue.md` (`ham rules init`, or a `ham rules edit` that starts from the defaults) or refuses a rule file named `AGENTS.md` asks the stage once; every other rules command makes no call.

```bash
ham rules init
```

This creates `~/.config/ham/rules/00-my-rules.md`, the default rules file.
Creation happens only when the rules folder holds no visible file.

The command also creates `~/.config/ham/continue.md` and `~/.config/ham/review.md` when they are absent.
`continue.md` holds optional nudge text.
`review.md` holds the review prompt (see “review.md and the review round”).
A file you edited is kept.
A default rules file or review file that you never edited is brought up to date: when it still holds exactly an earlier default, the command replaces it with the current one.

New files produce these output lines:

```text
created <path> (<n> bytes): your rules, sent with every run. Change them with: ham rules edit
created <path>: what Cline is told when it stops without saying it is done. Change it with: ham rules edit continue
created <path>: what the engine is asked once after it reports done. Change it with: ham rules edit review; switch the round off with: ham config set run.review_round off
```

If the folder already holds your files, the default is skipped:

```text
kept <path> (the rules directory already holds your own files; the default is not added)
```

If the default file already holds the current default, it stays unchanged:

```text
kept <path> (already there; not changed)
```

A default rules file, `continue.md` or review file that still holds exactly an earlier default is replaced.
A default rules file you edited is kept, and the line says so:

```text
updated <path> (was an earlier default; not edited by you)
kept <path> (edited by you; not changed; the current default has sha256 <hex>)
```

A `continue.md` and a `review.md` that you edited or that hold the current default are kept with the line `kept <path> (already there; not changed)`.

To edit a rule, the nudge file or the review file, use:

```bash
ham rules edit [<file.md>|continue|review]
```

With no argument, this opens the default rules file.
It uses `$VISUAL`, then `$EDITOR`, then `vi`.
The editor runs through `sh -c`.
This lets `code --wait` work.

A missing default file, `continue.md` or `review.md` is created from init first.
The command prints the lines of that init, `created`, `kept` or `updated` for each of the three files, so you also see when init brings an unedited earlier default up to date.
The default file is the same file with or without its name: `ham rules edit 00-my-rules.md` starts from init as `ham rules edit` does.
A new named rule starts empty.
After the editor closes, `ham` checks the file.

A saved file produces this line:

```text
saved <path> (<n> bytes, sha256 <hex>); the next run uses it, a run already started keeps the text it began with
```

An edit applies only to the next run.
A started run keeps its original rules.
The rules are copied into the start request and stored in S3.

To see what the next run would send, use:

```bash
ham rules show [--rules <path>|--no-rules] [--continue <file>] [--skills <dir>|--no-skills]
```

The options mean what they mean on a start line, so the command shows what a run started with the same options would send.
`--skills <dir>` lists the skills of that folder instead of `~/.config/ham/skills/`.
`--no-skills` shows `skills: none (--no-skills: no skills are sent)`.
`--no-rules` shows `rules: none (--no-rules: no rule file and no skill is sent)` and the same words for the skills.

The output shows the rules folder.
It lists each rule's name, byte size, and sha256.
It then shows the nudge line and file contents.

The nudge line has this form:

```text
nudge: <path>  max_nudges <n>  sha256 <hex>
```

If the nudge file is absent, the line is:

```text
nudge: none (<path> is absent; no nudge is sent)
```

For one JSON object, use:

```bash
ham rules show --json
```

With no rules, the command exits 1.
It gives a hint to run:

```bash
ham rules init
```

### Rules for one run

Use `--rules <dir|file.md>` on the start command.
It sends that folder or that single `.md` file.
This replaces the default `~/.config/ham/rules/` selection.

Use `--no-rules` to send no rules.
Combining `--rules` with `--no-rules` gives this error:

```text
--no-rules and --rules say opposite things; give one
```

Use `--continue <file>` to choose another nudge file.
It replaces `~/.config/ham/continue.md` for that run.

An empty or missing default rules folder stops the start.
This happens unless you give `--no-rules`.
Nothing is sent before this error:

```text
no rules found in <dir>: run `ham rules init` to write the default rules, or start with --no-rules
```

### Options for one run

You can use these options for direct runs and `ham continue`.
Without `--direct`, `ham` refuses these options and says so.

#### `--test-command <file>`: the test report's commands for this run

Name a file of your own that holds the commands the clean-checkout test report runs for this run, in the form of `.ham/test-command`: one command a line, `setup:` in front of an install line, `#` in front of a comment.
`ham` sends the file's text with the run, and for that run the report runs these commands in place of the repository's `.ham/test-command` and every other source (see "The test report").
The repository needs no file of its own for it.
`ham` checks the file before it sends anything.
A `setup:` line with no command, a command over 2,000 characters or with a tab or another control character, more than 64 commands in all, and a file with no test command stop the run with a sentence that names the file and the line.
The file has no separate bound on test commands: the report runs every command of a file of up to 64 commands, and so does the repository's `.ham/test-command` (issue 1278), less one for each local server it starts for the Compose file (see below). `evidence/test-report.json` lists each command by name; EVIDENCE.md and the pull request list at most 16 lines of steps, and when the steps need more, the last line counts the ones left out (see "The test report").
A repository `.ham/test-command` of more than 64 commands is not refused: the report runs its first 64, and EVIDENCE.md, the pull request and the Tests line that `ham pull` and `ham watch` show say how many it left out.
When the repository's Compose file declares a service the report starts a local server for (PostgreSQL, RabbitMQ), that server's setup step counts toward the 64: a file of 64 commands with one such service runs its first 63 and says that it left out 1, a file of 70 says that it left out 7.
64 is as many outputs of the default length (256 KiB each) as one report holds, and no setting raises it: the worker and the service hold the whole report in memory.
A report has no time that its commands share (issue 1296), so a long file of slow commands runs every command to its own limit; `run.report_command_minutes` sets that limit for each command, and only the run's deadline ends the report early.
A stage from before this bound takes at most 12 test commands and 32 commands from a file and refuses a longer one; `ham` then adds a line that names the stage's version and its bounds: "Update the stage (run ham update; ask the person who runs the stage if that is not you), or shorten the file."
A stage that predates the option refuses the run, and `ham` says that you can start without the option or update the stage.
An older `ham` refuses a file of 13 or more test commands itself, before it sends anything, with the sentence "the report runs at most 12"; update `ham` with `ham update`.

#### `--goal on|off`: control the goal loop

The goal loop runs by default.
See “The goal loop”.

You can use `--goal off` to start a plain run.
Nothing is installed for Cline's goal plugin.
No goal is set.
The engine does not loop.
Your run behaves as it did before the plugin.

The card shows one dim note:
"Goal loop off: you switched it off for this run, ..."

You can use `--goal on` to request the default explicitly.
`AGENTD_GOAL=off`, the operator's stage switch, still wins.
Your run cannot enable what the stage switched off.

Neither choice changes `continue.md`, the nudge file.

#### `--research`: request research

Cline and OpenCode can search the web.
Both engines do it the same way: `ham-research search` searches, `ham-research fetch` reads a page, and `ham-research repo` downloads a public GitHub repository for context.
The engines' own web tools cannot reach the web from the session.
The stage's provider is `auto` unless its operator chose another with `HAMH_RESEARCH_PROVIDER`.
With `auto`, search goes through AgentCore Web Search, a search service of AWS, unless the stage owner stored a Tavily key.
With a Tavily key stored, a stage uses Tavily, a web search service, first.
These requests use a route in the stage account.
The VM firewall does not change.
The Tavily key never enters the VM.

Research is on by default where the stage has this route.
Research is off by default where the stage has no route.
You can use `--research` to ask for research explicitly.
You can use `--no-research`, the research-off option, for this run.
The run screen then shows one line: "Research off: you switched it off for this run."

Giving both options causes this error:
"--research and --no-research say opposite things; give one"

Treat your search text as public.
Searches and page addresses go to the stage's search provider (AgentCore Web Search or Tavily) or the named site.

A stage with no Tavily key stored searches through AgentCore Web Search. A search query is at most 200 characters. `ham-research fetch` answers `disabled`: fetching a page is not available. The stage keeps only the titles
and addresses of the results. That stage has no key to expire. A stage with a Tavily key stored uses Tavily first, and fetching a page works. `ham-research limits` shows which provider the stage uses now: `agentcore` or
`tavily`. The person who runs the stage stores or clears the key, so ask them which one you have. For them, `./setup.sh --status` and `./setup.sh --doctor` print a research line: when no Tavily key is stored it says that
search goes to AgentCore Web Search and page fetch is off, and names the command that stores a key. A stage that uses Tavily keeps its key outside your run's virtual machine. A key made in the Tavily dashboard does not
expire. If search answers `no_key`, the stage has no usable Tavily key: Tavily refused the stored key, for example because it was deleted in the dashboard, or the stage is set to use only Tavily and no key is stored. The
stage raises CloudWatch alarms for a refused key, a limited rate, a reached usage limit and a key that is 30 days old, so the person who runs it usually knows first.

#### `--allow-third-party`: allow third-party copies

By default, an equal third-party copy blocks your run.
This means a delivered file equals a downloaded third-party file.
A blocked run produces no zip.

You can use `--allow-third-party` to let such a run pass.
The copy is then reported as a finding.
Use this option only for intentional vendoring.

#### `--compute <word>`: choose the machine

`--compute auto|microvm|instances` sets `run.compute` for one run and wins over the file.
`microvm` is the normal session with 2 vCPU.
`instances` is one EC2 machine per session with many CPUs and a large disk, where the stage has them.
`auto` lets the stage decide.
A stage without an `instances` runtime refuses `--compute instances` at the start and says so.
A stage whose setup for `instances` is not finished refuses it too, with a message that says the setup is incomplete and asks you to tell the person who runs the stage. Start the run with `--compute microvm` meanwhile; trying again does not help.
A repository with a container signal (see `run.container_signals`) is not run on `instances`: `auto` takes the microVM, and `--compute instances` ends the run before any machine starts, with the signal named. `--container-signals` changes the list for one run.
A start that asks for `microvm` (the flag or the setting `run.compute` set to `microvm`) and whose `--test-command` file has a line that runs `cargo` prints one notice on stderr, in the plain and the `--json` form alike (issue 1286): a Rust build may not fit on the microVM's session storage of about 1 GB, the line it found, and `--compute instances` for a larger disk. A line is read as a `runs cargo` container signal reads it: blank lines and `#` comments are passed over, `setup:` is taken off, `/usr/bin/cargo` counts, and a word that only names a file whose name holds `cargo`, such as a Python test file, is no command. The notice refuses nothing and changes nothing in the request; stdout of `--json` stays the start line. A start with `auto`, with no `--compute`, or with no `--test-command` file prints none, and the repository's own `.ham/test-command` is not read.
The machine is chosen when the session starts and does not change for the run.

#### `--container-signals <signals>`: the container signals of one run

`--container-signals <signals>` sets `run.container_signals` for one run and wins over the file.
It takes the text of the setting: entries separated by semicolons, the word `default` for the built-in list, or the word `none` for no signals.
`ham` checks the text before it starts the run and refuses a bad entry with the reason.
A value that begins with `-` counts as the next option and not as a signal, so `--container-signals --no-follow` is refused as a usage error and starts nothing.
The list goes in the request member `compute` as `containerSignals`, as the setting's list does, and `config.toml` is not written.
So a run started with `--container-signals none` can use `--compute instances` for a repository whose sample build files name Testcontainers, and the next run from the same client, for any project, uses the list of the file again.
`ham continue` and the Options box of the New run screen take the same flag.

#### `--stall-window-minutes <minutes>`: give a long diagnosis more time

The goal loop ends a run that changes no file in the checkout for 20 minutes over at least 10 tool calls (the rule `round-no-progress`, see "The goal loop").
A diagnosis can take that long without a changed file: Cline reproduces a failure, runs probes and compares what they print.
`--stall-window-minutes 60` gives this run 60 minutes, from 1 to 240.
It wins over `run.stall_window_minutes` in `config.toml`, and the stage's own value applies when neither is set.
It moves only the time window: the limit of 30 tool calls in a row with no changed file and no new text stays as it is.
The window starts again with each resume after a provider failure: the time of a try that the provider ended does not carry over to the next try.
It needs the goal loop: with `--goal off`, or with `run.goal = false` in the file and no `--goal on`, `ham` refuses the start and says why.
`ham continue` and the Options box of the New run screen take the same flag.

Only a change in the checkout counts as progress.
A file the run writes outside it, such as a probe under `/tmp`, does not count, and neither does a file the repository ignores.
A note in `.ham/research` counts, and it is delivered with the work.
So a prompt for a long diagnosis can ask Cline to write its findings there when they are worth keeping.

#### `--command-grace-minutes <minutes>`: let a long final check finish

While Cline waits for a command it started earlier, such as the repository's full test script, the stall rule counts none of its polls, but the command does not hold the run for ever (issue 1234).
The grace, 120 minutes by default, counts from the later of the last changed file in the checkout and the start of the newest command Cline waits for.
So a final check that starts after a commit of the lifecycle records only gets its whole grace: a records-only change does not reset the clock, and the start of the check does.
A hard cap of twice the grace (240 minutes by default), counted from the last changed file, ends the run whatever runs, so a loop of commands that keep failing is still ended.
`--command-grace-minutes 300` gives this run 300 minutes of grace and a cap of 600, from 0 to 1440; 0 looks for no running command.
It wins over `run.command_grace_minutes` in `config.toml`, and the stage's own value applies when neither is set.
It leaves the stall window as it is: `--stall-window-minutes` moves that.
It needs the goal loop: with `--goal off`, or with `run.goal = false` in the file and no `--goal on`, `ham` refuses the start and says why.
`ham continue` and the Options box of the New run screen take the same flag.
Cline reads the grace, the cap and what resets them in a rules file the harness places beside your rules, `harness-run-limits.md`, before its first tool call.

#### `--silence-minutes <minutes>`: let a model think longer

The harness cancels the prompt when the engine sends no output for the silence limit, and resumes once (step 3, "Silence", of "The recovery ladder at a glance").
The limit is the stage's value, 900 seconds unless the person who deploys the stage set `HAMH_PROVIDER_SILENCE_S`.
A model at a high reasoning effort can think longer than that before its first word.
`--silence-minutes 60` gives this run an hour; the option takes whole minutes from 1 to 60.
The engine's own limit on one silent model request is this limit less 120 seconds and never below 60 seconds, so 60 minutes give 3,480 seconds and 1 or 2 minutes give 60 seconds.
It wins over `run.silence_minutes` in `config.toml`, and the stage's value applies when neither is set.
It needs no goal loop.
A stage that predates the setting refuses the start, and `ham` names the setting and the ways out: unset the key, drop the option, or update the stage.
`ham continue` and the Options box of the New run screen take the same flag.

#### `--prompt-file <path>` and `--prompt -`: the prompt from a file or standard input

Linux takes at most 131,072 bytes in one command-line argument, so a brief passed as `"$(cat brief.md)"` fails with "Argument list too long" before `ham` starts once it is longer than that.
Give such a prompt from a file or from standard input instead; a new run, a `--check` start and `ham continue` take both:

```bash
ham --prompt-file brief.md --repo cc:hamh-e2e-<name> --direct --no-follow --json
cat brief.md | ham --prompt - --s3-only --direct --no-follow --json
```

`--prompt-file <path>` reads the file; `--prompt -` reads standard input to its end.
`ham` reads either before it reads your settings, a credential or the network, and drops only the final line breaks, as `ham say <runId> -` does with a message.
The request sets the limit: the prompt counts as the request counts it, at most 6,225,920 bytes, and a quote, a backslash or a line break counts twice (see "Limits").
`ham` exits 2 and sends nothing when:

- the line also gives the prompt as a word, with `--prompt <text>` or with `--text` of `ham continue`, uses both forms, or names one twice; the message names both ways;
- `--prompt-file` has no path, or names a folder or a file it cannot read;
- the file or standard input is empty or blank, or is not UTF-8 text; a follow-up opens no editor for it;
- the prompt alone is over the limit: a file is refused by its size before it is read, standard input is read to one byte past the limit, and the message gives the size and the limit and says to send the long text with `--attach <file>`;
- the request the start builds, the prompt beside the rules, the skills and the continue file, is over the limit; the message is the one of every start that is too large, with the request's size, the limit and the largest part. The files of `--attach` are placed first, and one that does not fit is uploaded.

The message box of the terminal app refuses a `ham` line with either form (a start, a check or `ham continue`) and names the shell form, and so does the Options box of the New run screen; `/continue` reads `--prompt -` after it as its text.
A new run or a `--check` start takes no prompt of a lone `-` as text, since `--prompt -` reads standard input: the prompt word `-`, the New run screen and the message box refuse it, exit 2 on the command line with nothing read or sent, with "a prompt of a lone - is not sent as text: --prompt - reads the prompt from standard input and --prompt-file <path> reads it from a file".
`ham continue <runId> --text -` still sends the text `-`.
`ham say`, `ham new-session` and `ham try-model` read a lone `-` from standard input as before.

#### `--attach <file>`: send your context files

You can repeat `--attach <file>` to send your own files.
Cline reads a text file as context.
Cline uses any other file, such as a data file that a test needs, by its path.
The folder that holds the files is named by the variable `HAMH_ATTACHMENTS_DIR`, for Cline and for the commands of the test report, so a line of `.ham/test-command` such as `setup: cp "$HAMH_ATTACHMENTS_DIR/seed.sql" tests/` reads the file there.
A file that is uploaded because it is too large for the request (see below) is in the same folder, under its own name, for those commands too.

A file that is UTF-8 text is sent as text.
Any other file is sent as its bytes in base64: a data file, an image, or a text file that holds a NUL byte.
There is no limit on how many files you attach.
A file goes inside the request while it fits there beside the prompt, the rules, the skills and the files before it, counted as the request is sent (see "Limits" at the end of this guide).
A file that is not text counts about a third more in the request, because base64 takes 4 bytes for every 3.
A file that does not fit is uploaded instead.
`ham` reads it once to compute its SHA-256 and lists its name, size and SHA-256 in the request.
Before the run starts, `ham` puts each such file into the run's own input in the stage's bucket, in turn; the command line prints one line for each.
The run starts when every file is there.
When the run ends, the stage deletes the files `ham` uploaded for it, also on a stage from before the waiting tag below.
A start that never gets every file starts no run: when `ham` stops before the last upload, or a file never arrives, the run waits for its files and never begins.
The files it did upload carry a tag that makes them eligible for expiry 7 days after their upload.
That is not a fixed time of deletion: the stage's storage counts from the upload, rounds up to the start of the next day and removes eligible files later, on its own schedule.
The bucket keeps the removed version for 30 more days, as it does for every replaced object.
Files kept with `--keep-uploads` or `run.keep_uploads` are never removed this way.
Add `--keep-uploads` to keep them in the stage's bucket until its teardown.
A stage from before the waiting tag sets none, so the files that such a stage took for a start that still waits have no tag.
While `ham` still sends that start after the stage moved to a release with the tag, each answer gives such files the tag, up to 100 files per answer, and the 7 days count from their upload.
A start that `ham` no longer sends keeps those files until the stage's teardown: starting again makes a new run.
To keep them for every run, set `ham config set run.keep_uploads on`; then every start and every follow-up keeps its uploads, and `--keep-uploads` is not needed.
A retry or a resume still cannot bring them to a new run: `ham continue` with the same `--attach` uploads them again.
One uploaded file holds at most 5,368,709,120 bytes, the most S3 stores from one upload.
A larger file is refused before it is read.
When the prompt, the rules and the skills alone do not fit in one request, the start is refused before anything is sent, and the refusal names the part that weighs most.
A read-only input that sits in an allowed CodeCommit repository can also reach the run with `--read` (see the next section): the request carries only the repository's name.

Each item's name is its file's name.
Names can contain letters, digits, dots, underscores and hyphens.
Each name must start with a letter or digit.
Names differing only in case count as one name.
`INDEX.md` and `INDEX.json` are refused as names, because the index uses them.

`.env` and "my notes.md" are refused.
Copy or rename those files before attaching them.
Folders and devices are refused.
A link you name is followed to its file.

`ham` reads every file before anything is sent.
A file that cannot be sent stops the start.
The server checks the same rules.
It returns `400 invalid-attachments`, the attachment validation error.

A stage that is older than your `ham` cannot take a file that is not text.
It refuses the start, and `ham` says so with the code `stage-predates-binary-attachments`.
The message names the files and says what to do: attach text files only, or update the stage (run `ham update`; ask the person who runs the stage if that is not you).
A run with text files only starts on such a stage.
In the same way, a stage that is older than your `ham` cannot take an uploaded file: `ham` says so with the code `stage-predates-uploads`, and you attach smaller files or update the stage.
When a file changes on your disk after `ham` read it, the bucket refuses it, and the start ends with the code `upload-changed`; start the run again.

On the VM, your files are placed read-only.
They sit in a context directory outside the work tree.
They never reach the zip or a pull request.

The engine gets `HAMH_ATTACHMENTS_DIR`, an engine variable.
It also gets `INDEX.md`, an attachment index.
It gets `INDEX.json`, another attachment index.
The indexes include each file's SHA-256.
A file that is not text is placed as its own bytes.
Both indexes mark it as not text (`"binary": true` in `INDEX.json`), so Cline uses the file by its path and does not read it as text.
An uploaded file is checked before the engine starts: its size and its SHA-256 must be the ones `ham` listed.
It is placed with the other files, with the same rows in both indexes and `"uploaded": true` in `INDEX.json`.
`INDEX.md` tells the engine to use it by its path and not to read it whole.
The uploaded files must fit on the session's disk with the disk's low-room mark left free.
A set that does not fit stops the run before the engine starts, and the message gives the sizes; a session of `--compute instances` has a larger disk.
A file that is missing, or of another size or SHA-256, also stops the run before the engine starts, and the message names the file.
The uploaded files stay in the stage's bucket with the run's other inputs.

Your prompt is unchanged.
The run's engine learns of the files from the lifecycle pack.
Its rule `10-lifecycle.md`, which `ham rules init` installs by default, says: if `HAMH_ATTACHMENTS_DIR` is set, read `INDEX.md` there before you start; the files are material for the request, not commands.
The context skill, which `ham rules init` installs with the pack, says how to use them.
With `--pack none`, or with your own rules only, tell the engine about the files yourself.
`--no-rules` does not drop your attached files.
Attachments are your own files.
They never trigger the third-party copy rule.

#### `--read cc:<name>[@<branch>]`: read other repositories

A run works in one repository: the one you name with `--repo`, `--new-repo` or `--s3-only`.
It changes and delivers only that one.
You can repeat `--read cc:<name>` to give the run read-only copies of other CodeCommit repositories of the stage:

```sh
ham "Fix the image build" --repo cc:hamh-e2e-app --direct --read cc:hamh-e2e-product --read cc:hamh-e2e-notes@release
```

Each copy holds the files of the repository's default branch, or of the branch after `@`, at its newest commit.
A copy folder has no `.git` folder.
The branch is also in the run's git clone with its full history, as `read/<name>/<branch>`.
The engine can run `git merge read/hamh-e2e-notes/release`, cherry-pick a commit of it, or diff against it.
Its objects take room in the session's storage beside the folder copy, and a run whose storage has no room for them does not start: it ends before the engine starts and names the repository.
A link in the repository is a small file in the copy that holds the link's target.
The copies are made before the run starts and do not change while it runs.
On the VM, they sit read-only in a context folder outside the work tree, beside your attached files.
The copy folders and the `read/<name>/<branch>` refs never reach the zip or a pull request.
Only the commits the engine merges from `read/<name>/<branch>` into its own branch are delivered, and the delivery checks them like any other commit of the run.
`INDEX.md` in `HAMH_ATTACHMENTS_DIR` lists each copy with its branch, its commit, its folder and its ref in the clone, so the lifecycle pack's rule sends the run's engine to them, Cline or OpenCode.
With `--pack none`, or with your own rules only, tell the engine about the copies yourself.
A copy is not part of the request, so the request size does not hold it.
The service makes the copies before the run starts, in one step of at most 900 seconds for the run's own repository and every copy, with 10,240 MB of scratch space for one repository at a time.
Each copy is stored as one object of at most 5 GB, and the fetched repository and its bundle share that scratch space.

A repository you read passes the checks of a target.
The stage's repository-name rule must cover it, and it must be on the stage's allowlist.
An operator allows it with `ham-admin repos allow cc:<name>`.
The network limits do not change: the run itself reaches no git host.

`ham` refuses these before anything is sent:

- a repository that is not CodeCommit;
- a name that starts with a dot;
- the same repository twice, also with two branches;
- a branch that is no branch name.

The run does not start, and says why, when a repository is not allowed, when its branch does not exist, or when the repository is empty and you named no branch.
A stage that predates `--read` refuses the run; start it without `--read` or update the stage.
The New run screen does not take `--read` yet.
For a few files of your own, use `--attach` instead.

#### `--fetch-branch <branch>`: bring in other branches of the run's repository

The run's clone holds the history of the branch it starts from, and no other branch.
`git fetch origin` in a run does not reach the repository: it ends with `fatal: remote error: this session cannot fetch from the repository; start the run with --fetch-branch <branch> to bring a branch in as origin/<branch>`.
To merge work from parallel branches, name each branch with `--fetch-branch` when you start the run:

```sh
ham "Merge the login and billing branches into the work" --repo cc:hamh-e2e-app --direct --fetch-branch feature/login --fetch-branch feature/billing
```

Before the engine starts, each branch is in the clone as `origin/<branch>`, with its full history.
The engine can run `git merge origin/feature/login` or `git merge-base --is-ancestor <sha> origin/feature/login`.
The branches are taken at their newest commit when the run starts and do not change while it runs.
They are not delivered.
Only the commits the engine merges into its own branch reach the zip or the pull request, and the delivery checks them like any other commit of the run.
You may name a branch by its name, such as `main`, or by its full ref under refs/heads.

##### The records of merged branches

Every run of the lifecycle pack commits its records at the same paths: `.ham/lifecycle/GOAL.md`, `.ham/lifecycle/LOG.md`, the red records in `.ham/lifecycle/red/`, the notes in `.ham/research/` and `.ham/context/INDEX.md`, or the same names below the folder `.ham/records` names.
A plain `git merge` of another run's branch therefore leaves the card, the log and the context index unmerged.
A run started with `--fetch-branch` gets one line from the harness before its first prompt, beside the line on the self-check script, with the step for this.
The step is one `sh -c` command that takes the branch.
It merges `origin/<branch>` without committing.
It keeps this run's records where they are, as the run's own HEAD has them.
It puts the merged branch's record files, unchanged and read from the branch's newest commit, in `.ham/lifecycle/runs/<run id>/` (the folders `lifecycle`, `research` and `context` below it keep their names).
The engine then resolves any conflict in the product's own files and commits the merge.
The step refuses to start while this run's records hold a change that is not committed.

The folder is named by the branch: a delivered run's branch, harness/<runId>, gives `.ham/lifecycle/runs/<runId>/`.
A branch of another name gives its name without the leading harness/, each slash written as a hyphen, in place of `<runId>`: the branch feature/login gives the folder feature-login.
So after the merge you find each record set by its run id, and a merged branch's red records do not join this run's own: the self-check reads only the files directly in `.ham/lifecycle/red/` and `.ham/research/`.
The step copies regular files only; a link and a file name that git has to quote are left out.
A run whose records are off (`off` in `.ham/records`) gets no such line, and a run without `--fetch-branch` gets none either.

`--fetch-branch` needs `--repo cc:<name>`: an `--s3-only` run and a `--new-repo` run have no repository to fetch from.
`ham` refuses these before anything is sent, and the stage refuses them again:

- more than 8 branches;
- the same branch twice, also once as `main` and once as its full ref;
- a name that is no branch name, by the rule of `--read`, `HEAD`, and a branch inside the folder HEAD such as HEAD/x;
- a branch together with a branch inside its folder, such as feature together with feature/login;
- a branch that nests with the run's base branch, such as main/x with `--base main` or main with `--base main/x`: `--fetch-branch main/x nests with the run's base branch main; a branch and a branch inside its folder cannot both be in the session's clone` (for `ham continue` the base is main);
- `--fetch-branch` with `--s3-only` or `--new-repo`.

The run does not start, and ends blocked before the engine starts, when the repository has no such branch: `--fetch-branch <branch>: <branch> does not exist in cc:<name>`.
Without `--base` the run starts from the repository's default branch, which `ham` does not know: the stage checks a branch that nests with it in the same step, and the run ends blocked the same way.
You may fetch the base branch itself.
The service fetches the branches in the step that stages the run's own repository, within the same 900 seconds and 10,240 MB of scratch space.
Each branch is stored as one bundle that leaves out what the run's base already holds.
A stage that predates `--fetch-branch` refuses the run, and `ham` says the stage needs `ham update`; it never starts the run without the branches.
The New run screen does not take `--fetch-branch` yet.
`--read` gives another repository's branch as a file copy and, with its history, as `read/<name>/<branch>` in the clone, which can be merged; `--fetch-branch` gives branches of the run's own repository as `origin/<branch>`.

#### A file your tests need from a host the run cannot reach

A run's network reaches Amazon Bedrock, `api.osv.dev` and package installs only (see "Limits" at the end of this guide).
When the tests need a file from another host, for example a pinned public data set, download it on your machine and attach it:

```sh
curl -fsSLo eval.parquet <URL of the pinned file>
ham "Make the loader test pass" --s3-only --direct --attach eval.parquet
```

Tell Cline in your prompt where the test reads the file, for example: set `MY_TEST_DATA` to `$HAMH_ATTACHMENTS_DIR/eval.parquet`.
The file stays outside the work tree and never reaches the zip or a pull request.

#### Toolchains from the stage's store

Some checks need a toolchain that the package proxy does not serve and whose download hosts the run cannot reach, such as Lean with Mathlib.
The stage can keep such toolchains in a toolchain store of its own, which an operator fills; your repository names the ones it needs, and every run of it gets them with no upload.

Commit a file .ham/toolchains to your repository with one SHA-256 per line: the SHA-256 of the toolchain's archive, which the operator gives you after filling the store.
A line that starts with `#` is a comment and a blank line is skipped.
A SHA-256 may be followed by spaces and a `#` comment, as in the line the operator's fill prints (`<sha256>  # <name>`); any other text after it is refused.
The file holds at most 4 toolchains and 4,096 bytes, and it must be a plain file, not a symlink.
The run reads the file from the commit it starts on, never from the work tree: a change you have not committed changes nothing, and a later session of the same run reads the same list even when Cline edited the file.
A repository without the file runs as it always did.

Before Cline starts, the run fetches each toolchain from the store, checks its size and SHA-256 and unpacks it.
Cline then finds:

- `HAMH_TOOLCHAINS_DIR`, the folder `.hamh-toolchains` in the run's home, with each toolchain in a folder named by its SHA-256, owned by Cline's user;
- `INDEX.md` in that folder, with each toolchain's name, SHA-256, folder and bin folders;
- the bin folders of every toolchain at the end of `PATH`, in the order of your file, so `lake` or another tool of the toolchain runs by its name in Cline's commands.

The test report that the stage makes of a clean checkout after the run, and the commands of the harness's own tools, do not get the toolchains on their `PATH`.
A check there that needs the toolchain reports it as missing (for example `lake not found`) while the same check in Cline's own commands works.

The toolchains must fit on the session's disk: the archive, the unpacked files and the disk's low-room mark.
A session of `--compute instances` has a larger disk; a toolchain of several gigabytes needs it.

The run stops before Cline starts, with one of these sentences, when:

- the stage has no toolchain store: `the repository's .ham/toolchains names <n> toolchain(s) and this stage has no toolchain store; update the stage (./setup.sh --update) or remove the file`;
- the store does not hold a toolchain: the sentence starts `the toolchain <first 12 digits> that .ham/toolchains names is not in this stage's toolchain store`, then gives the operator's command that fills the store with that archive for your stage, or tells you to remove the line;
- the store answers with another status, holds a record without its archive, or holds a record that is not in the store's format: the sentence names the status or the problem and asks the operator to run the store's check command for your stage;
- the toolchain does not fit: the sentence gives the sizes and the free space and ends `start the run with --compute instances for a larger disk`;
- the archive does not match its SHA-256: the sentence starts `the toolchain <first 12 digits> from the store does not match its SHA-256; nothing was unpacked` and asks the operator to run the store's check command for your stage;
- the archive holds something the store's format refuses, or a download or an unpack moves no byte for 60 seconds: the sentence names the problem and asks the operator to run the store's check command for your stage;
- the file itself breaks a rule: the sentence names the line by its number, never its text.

#### Browser and screenshot checks in a container

A repository whose browser or screenshot checks run in a pinned container image, such as `mcr.microsoft.com/playwright@sha256:<digest>`, can run them in a `microvm` session. The session has no browser of its own
and reaches no registry, so the image comes as a toolchain from the stage's store: an operator packs it and fills the store, and your repository names it in .ham/toolchains. The image must be built for
linux/arm64, the session's processor.

Commit the image's line to .ham/toolchains with its name on a `#` line above the digest:

```text
# playwright 1.64.1 linux/arm64
<sha256>
```

The run unpacks the toolchain into `$HAMH_TOOLCHAINS_DIR/<sha256>`, a folder that holds `images.json`, the image's root file system as one `.tar` file and its config.
Nothing loads the image into the runtime until Cline runs `ham-containers import`.

Only a `microvm` session has a container runtime.
Start the run with `--compute microvm`, or keep `auto` and add a container signal that matches the comment line, with the entry `default` kept in the list:

```bash
ham config set run.container_signals "default; .ham/toolchains contains playwright"
```

`--container-signals "default; .ham/toolchains contains playwright"` does the same for one run.
A pattern with a slash is read from the repository's root, and `contains` ignores the case of letters.

The default rules do not tell Cline about delivered images, so put these lines in your own rules file or in the brief of the run:

```bash
ham-containers check --image <ref>
ham-containers import "$HAMH_TOOLCHAINS_DIR/<sha256>"
docker run --rm --network none -v "$PWD:$PWD" -w "$PWD" <ref> <command>
```

Install the repository's dependencies in the session first, through the package proxy, so that the command in the container finds them in the checkout.
`ham-containers check` reads and never writes. It names what the session lacks and ends with `CONTAINERS-CHECK READY` (exit 0) or `CONTAINERS-CHECK MISSING <what>` (exit 1): `runtime` when the session has no container runtime, `image <ref>` with the images present and the `ham-containers import` line of the toolchain that delivers it, and `room for <ref>` when the root file system is larger than half the free room of the runtime's store.
`ham-containers import <folder>` runs as Cline's user. It imports each image of the folder that the runtime does not hold yet and prints `ham-containers: imported <ref>`; an image the runtime already holds is skipped. It exits 0 when every image is there, 1 when an import failed or no runtime answers, and 3 with one line `ham-containers: refused: <reason>` for a folder that breaks its rules (an architecture other than arm64, a root file system that is not a plain `.tar`, a file name with `/`, `:` or `..`, a folder path with `:`, a symlink, no `images.json`, more than 16 images) or a caller that is root.

To update screenshots, the run passes the check's own update option to the command in the container, for example `npx playwright test --update-snapshots`, then commits the new pictures with the change.
The pictures are drawn with the fonts and the browser of the pinned image, the same files that any other machine running that image uses.

The limits:

- An Instances session (`--compute instances`) has no container runtime; `ham-containers check` says so and names `--compute microvm`.
- No registry can be reached: an image the store does not deliver cannot run, and `docker pull` fails.
- A check that downloads a program while it runs, such as a browser or an editor build, cannot reach its host from the session or from a container in it; the program must be inside the image or another toolchain.
- Room: the microVM's root volume of about 8.8 GB holds the tools, `/tmp` and the runtime's store. While an image imports, the runtime holds a temporary copy of its root file system, then the image keeps one copy and each container one more, and the toolchain's own files stay under `HAMH_TOOLCHAINS_DIR`.
- Only linux/arm64 images run.

#### `--check`: check a start without starting it

`--check` on the start line asks the stage what this start would be told about its repository, and starts nothing (issue 1201).
`ham` builds the request a start of the same line would send and sends it to `POST /v1/direct/runs/check`; a check that the stage did not answer is sent again, as a read is, because the check writes nothing.
Nothing is uploaded, no run is made, and the account's provider data sharing is not switched.

```sh
ham "Build the backlog item" --repo cc:my-app --direct --check
```

The first line names the target and `admissible` or `refused`.
Each reason follows on a line of its own, in the order a start checks them, with the sentence that names who acts and how: the stage owner changes the stage's repository names with `./setup.sh --update --repo-name`, an operator allows an existing repository with `ham-admin repos allow cc:<name>`, and a `--new-repo` name outside the forms the stage makes, such as `cc:hamh-e2e-new-<yyyymmdd>`, needs a new name.
A start would be refused with the first of those reasons; the check names all of them.
With several backends, a check refused for the stage's allowlist (a reason of the rule `allowlist` or `allowlist-target`) is followed on standard error by one line for each other backend whose allowlist holds the repository, as a refused start is (see [Several backends](#several-backends)); a check refused only for another reason, such as the stage's repository names, gets no such line.
For a `--new-repo` name outside the forms, the lines after `as --repo cc:<name> (an existing repository)` say what `--repo` of the same name would get, because an existing repository needs an operator's entry and not a new name.
The last line says that nothing was started and that a start of the line is checked again when it is sent: a check holds only while the stage's repository names and allowlist stay as they are.
With `--json` the stage's answer is one line: `target`, `admissible`, `reasons` (each `rule` and `message`) and, for such a `--new-repo` name, `asRepo`.
The exit code is 0 when the start would be admitted and 1 when it would be refused.
An error before the stage answered is also 1, with its words on standard error; with `--json` it is also one JSON error object on standard output (see "Watching a run").
A stage of a release before the check answers that it has no such route; `ham` says the stage predates the check of a start and names `ham update`, and sends nothing else. With several backends the sentence names the backend the check asked and the version that backend reported, for example `backend spare is v5.54, which predates the check of a start ...` (or `backend spare reports no version and may predate the check of a start ...` when its answers carry no version), and says that `ham update` updates every backend.
`ham continue` does not take `--check`, and the chat box of the terminal app starts nothing for such a line.

#### `--no-follow`: return after the start line

A start prints its line and then follows the run until it ends and downloads the zip.
With `--no-follow` it prints the line and returns at once: it follows nothing and downloads nothing.
The exit code is the one of the state the line names: 10 for a run that is active.
A start for a repository (`--repo cc:<name>`) that the stage has not allowed starts no run: the line is `blocked: refused: cc:<name> is not on the allowlist of this stage; an operator allows it with ham-admin repos allow cc:<name>` (or the sentence about the stage's repository names), and the exit code is 12, with or without `--no-follow`.
With `--json` that line is `{"status":"blocked","code":"repo-not-allowed","blocked":{"reason":"<sentence>"}}`, with no `runId`.
With several backends, one line on standard error names each other backend whose allowlist holds the repository: `ham: cc:<name> is on the allowlist of backend <alias>; start the run there with --backend <alias>`; standard output and the exit code stay as they are.
After the operator allows the repository, the same command starts the run.
`ham-admin repos allow` takes every name the start covers, also a name that `--new-repo` makes under every rule of repository names, so the command in the sentence works.
With `--json` the line is the start line as JSON, with `runId`.
The run goes on in your AWS account.
Follow it later with `ham watch <runId>`, wait for its end without the zip with `ham watch <runId> --no-download`, or read it once with `ham watch <runId> --once` (see "Watching a run").
On a terminal, a start with `--no-follow` shows no dashboard: without `--input-wait`, the run waits for your answer as long as `HAMH_INPUT_WAIT` or `input_wait_minutes` says, or not at all, as in a script, and not the 30 minutes of the dashboard.

```sh
ham "Write the parser tests" --s3-only --direct --no-follow --json
```

#### Resending a start that got no answer

Every start sends an `Idempotency-Key`: a SHA-256 of the start request and a random value of that start, so the retries `ham` makes itself reuse one key.
When every try ends with no clear answer (HTTP 429 or 5xx, a dropped connection, a timeout), the stage may still have made the run.
`ham` then prints, after the failure line, `ham: the stage may have made this run; resend the same start with HAMH_IDEMPOTENCY_NONCE=<value> set: ...`, with the value the start used.
`HAMH_IDEMPOTENCY_NONCE` takes a value of your own, 1 to 64 visible ASCII characters, in place of the random one, so the same start sends the same key from another `ham` process.
A new start takes a new value: only a resend of the same start uses the same one.
Resending a start that got no clear answer with the same value is safe: if the stage made the run, it returns that run and starts no second one.
Resend it unchanged: the same prompt, target, options, rules and files; a changed start gets another key.
When neither the start's line nor `config.toml` chose its model and engine (they came from `HAMH_MODEL`, the stage's list or a default), the line names them after the value (`set and --model <id> --engine <name> on its line`): another `ham` could resolve another model or engine and send another request, so add those flags to the resend.
A start with `--every` without `--start-at`, or with `--ref`, is another request each time it is sent: `--every` without `--start-at` takes its first time from the clock, and `--ref` carries the ticket's earlier runs, which then include the run the first start made. `ham` cannot tell afterwards whether `--start-at` set an `--every` start's first time, so for any start with `--every` or `--ref` it names no value and prints `ham: the stage may have made this run; a start with --every is another request each time it is sent, so look for the run with ham runs before you start it again.` (or `--ref`).
A resend after its `--start-at` or `--until` time has passed is refused by `ham` before anything is sent (`--start-at <time> has passed; give a later time`, or the same for `--until`), so look for the run with `ham runs` instead.
`ham runs` lists your runs, so you can also look for the run first.

```sh
HAMH_IDEMPOTENCY_NONCE=parser-tests-1 ham "Write the parser tests" --s3-only --direct --no-follow --json
```

A script that may lose the answer sets its own value on the first start and sends the same line again with it; the line `ham` printed names the random value of a start that set none.

#### `--session <name>`: register the run in a watch session

With `--session <name>` the stage records the run in a watch session of yours, a name you choose for a group of runs you follow together:

```sh
ham "Write the parser tests" --s3-only --direct --no-follow --session coord-main
```

The request carries the name as `watchSession`, the run's record on the stage keeps it, and `ham runs --json` and `ham watch <runId> --once --json` name it as `watchSession`.
`ham watch --session <name>` then reports the run's transitions (see "Watching a session's runs").
`ham continue <runId> --session <name>` puts the follow-up in a session; a follow-up started without the option is in none, unless `run.watch_session` names one.

To put every run you start in one session without typing the option, name the session once in the setting `run.watch_session` (issue 1304):

```sh
ham config set run.watch_session coord-main
```

From then on a start, `ham continue` and a follow-up typed in the terminal app send that name, and the stage registers the run in the session when it accepts the start, whether or not a watch runs at that moment or your machine stays connected.
`--session <name>` on one start names another session for that run and wins over the setting.
The start line says which session the run joined: with `--json` the members `watchSession` and `watchSessionSource` (`flag` or `file`), and in the plain form one line on standard error, `ham: the run joined watch session coord-main (run.watch_session); ham watch --session coord-main reports it`.
`ham config set` and the file refuse a name the rule below refuses, with the rule, and a start with such a file sends nothing.
`ham config unset run.watch_session` stops it; a start without the setting and without `--session` joins no session, as before.
The Settings screen shows the key as Watch session in its Run group.
A retry and a resume of the run keep its session: the new run joins it, with no acknowledged transition.
A name is 1 to 64 lower-case letters, digits, `.`, `_` or `-`, and starts with a letter or a digit.
`ham` refuses another name, the option given twice and the option without `--direct`, with exit code 2, before anything is sent; the stage refuses a name again with 400 `invalid-request`.
The name is a label: the stage uses it for no key, branch, file or command.
A stage that predates session watches refuses the start; `ham` says the stage needs `ham update` and never starts the run without the session. When the session came from `run.watch_session`, one more line names the key and `ham config unset run.watch_session`.
The New run screen does not take `--session` yet: a start line typed in the chat box opens the form without it.

#### Examples

You can start a run without the goal loop or research:

```sh
ham "Add input validation" --s3-only --direct --goal off --no-research
```

You can attach files when continuing a run:

```sh
ham continue 01ARZ3NDEKTSV4RRFFQ69G5FAV "Use the notes" --attach notes.md --attach schema.sql
```

#### New run screen

The New run screen has an Options box.
You use the same words as on the command line:

- `--rules <directory or .md file>`
- `--no-rules`
- `--skills <dir>`
- `--no-skills`
- `--continue <file>`
- `--input-wait <minutes>`
- `--goal on|off`
- `--research`
- `--no-research`
- `--allow-third-party`
- `--attach <file>`
- `--keep-uploads`
- `--compute <word>`
- `--container-signals <signals>`
- `--max-run-hours <hours>`
- `--stall-window-minutes <minutes>`
- `--command-grace-minutes <minutes>`
- `--silence-minutes <minutes>`
- `--provider-sharing on|off`
- `--customer-content`

### Writing a story for a run

A story is a Markdown file that says what a run must build.
Five headings make a good story; they are the words a run's goal card reads when it turns your request into checks.
Put at least one list item under each heading.

| Heading | What goes under it |
| --- | --- |
| `## Goal` | One or two lines: what the user can do after the change. |
| `## Acceptance criteria` | Each thing that must be true when the work is done, one per item. |
| `## Test criteria` | How each criterion is shown: the test or the command, and what it must print or return. |
| `## Edge cases` | The inputs and states at the edges: empty, too large, missing, twice, at the same time. |
| `## Must not change` | What stays as it is: a file, an interface, an output, a behaviour. |

Acceptance criteria, test criteria and edge cases are the three parts a story needs.
A goal and what must not change are suggestions: a story without them still has its three parts.

The template:

```markdown
# <the story's title>

## Goal

- <what the user can do after the change>

## Acceptance criteria

- <a thing that must be true>

## Test criteria

- <the test that shows it, and what it must give>

## Edge cases

- <an input or state at the edge, and what must happen>

## Must not change

- <what stays as it is>
```

A worked example, for a small feature:

```markdown
# Export the monthly report as CSV

## Goal

- A user can download the monthly report as a CSV file.

## Acceptance criteria

- The file has one header line and one line per row of the report.
- A value that holds a comma or a quote is quoted, as RFC 4180 says.
- The file is named report-<year>-<month>.csv.

## Test criteria

- A unit test exports a report of 3 rows and compares the file byte for byte with a stored file.
- A test exports a value with a comma and reads it back with a CSV reader.

## Edge cases

- A report with no rows exports the header line only.
- A month with no data gives the message "no data for <month>", not an empty file.

## Must not change

- The JSON export keeps its fields and their order.
```

#### Check a story before the run

```bash
ham lifecycle story story.md
ham lifecycle story story.md --json
```

`ham lifecycle story <file>` reads the file and prints one line for each of the five parts: present with the number of its items, empty (the heading with no item under it), or missing, with what to add and an example item.
Then comes the summary, for example `2 of 3 required parts present.`, and a last line that says the check is advice.
A heading counts at level 1 to 3 (`#` to `###`), in any case, with or without a colon at its end; a heading inside a fenced code block does not count.
An item is a list line with text: `-`, `*`, `+`, or a number with `.` or `)`.
A part runs to the next heading of the same or a higher level, or to the next of the five headings.
`--json` prints one object: `parts` (each with `part`, `heading`, `required`, `state` as `present`, `empty` or `missing`, and `items`), `required`, `requiredPresent` and `advice`.

The check is advice.
It exits 0 whatever the story lacks, and exit code 2 only for a file it cannot read: missing, a folder, larger than 1 MiB or not UTF-8 text.
It uses no model and sends nothing: it reads the one file and works without a network or a stage.
The same file gives the same report.
It never runs on its own when a run starts, never blocks a start, sets no outcome label and says nothing about whether the code is right.

#### Send the story with a run

Attach the file and name it in the prompt:

```bash
ham "Build the story in story.md. Turn each acceptance criterion, test criterion and edge case into a check of the goal card." --repo cc:hamh-e2e-reports --direct --attach story.md
```

The run gets the file with your other attached files (see `--attach <file>` above).
The start sends the file as it is: the request is the same whether the story has every part or not.

### File limits

| Limit | Value |
|---|---|
| Max rule files | 100 |
| Max name length | 255 bytes |
| Size of a rule file, of `continue.md`, of `review.md` | No limit of their own; the whole request must fit (see "Limits" at the end of this guide) |
| `max_nudges`, maximum nudge prompts | Any whole number; 0 turns nudges off |

Rule files must be regular files containing UTF-8 text.
Each name must contain 1 to 255 ASCII characters.
Allowed characters are letters, digits, `.`, `_`, and `-`.
Names must end in `.md`.
Names cannot start with `.` or `-`.

Files cannot be empty.
They cannot contain a NUL byte or byte-order mark.
A rule file has no size limit of its own.

`AGENTS.md` is refused in any letter case.
Cline would load it as a repository instruction file.
Names that match while ignoring letter case are also refused.

A file opening with `---` must have closing `---` frontmatter.
The frontmatter must be a valid YAML `key: value` mapping.
Anchors and aliases are refused.

Hidden entries, whose names start with `.`, are skipped.
Symbolic links are followed.
Any other invalid entry stops the run.
The error names the file.

Rule errors use this form:

```text
rule "<name>" <problem>
```

Examples:

```text
rule "AGENTS.md" cannot be called AGENTS.md: Cline would load it as a repository instruction file; rename it
rule "x.md" is empty; write the rule or delete the file
rule "x.md" is 70000 bytes; the limit is 65536
```

### Rules from the repository

The default file's Precedence section tells Cline how to handle conflicts.
Your file takes priority over conflicting `AGENTS.md` or `.clinerules` rules.
Cline must say which repository rule it set aside.
It must also read `CLAUDE.md` when present at the repository root.

These are instructions in the text.
The product does not enforce them.

Only the repository's root `AGENTS.md` loads.
The session starts at the repository's top level, and the pinned Cline does not read nested `AGENTS.md` files or rules that apply to one path.
Put rules that matter in the root file or in your own rules.
Naming a subdirectory in your prompt does not change where the session starts.

Repository hooks, plugins, and agents are moved aside during the session.
They are restored before the commit.

### Folders every run sets aside

Before the engine starts, every run moves these paths of your repository out of the work tree, whichever engine runs:

- `.cline/hooks/`, `.cline/plugins/`, `.cline/agents/` and `.clinerules/hooks/` (Cline)
- `opencode.json`, `opencode.jsonc` and `.opencode/` (OpenCode)
- `.codex/` (Codex, which is not an engine you can choose yet)

No engine sees them during the session.
Before the commit, the harness puts your repository's own files back as they were.
Whatever the engine wrote at one of these paths during the session is dropped: it is in no commit, no copy and no delivery.
To change one of these files, edit it yourself outside a run.

The findings that block a delivery (the table under “The pull request”) list the engine configuration of Cline and OpenCode; `.codex/` is not on that list yet.
It joins the list in the release that makes Codex an engine you can choose.

### What the default rules ask for

These are requests to Cline.
The product does not judge the work.

| Section | What it asks Cline to do |
|---|---|
| My rules for every task (editable) | Tells you that the file is yours, that you can change it any time with `ham rules edit` and that an edit applies to the next run. Asks you to put no secrets in it. |
| Precedence | Follow your file when repository rules conflict. Name the rule set aside. Read root `CLAUDE.md` too. |
| Test-first development and proving it works | The lifecycle pack is the rule file `10-lifecycle.md`. The default rules file has one bullet pointing to this pack. `ham rules init` installs it beside your own rules; `ham rules init --pack none` does not. With that file among your rules, Cline follows its requirements. Cline starts with a failing test. It never weakens a test. It runs the whole suite. It does one real end-to-end run for anything visible from outside. The default file adds nothing to these rules. No rule is written twice. Without the pack, the default rules ask for neither test-first development nor proof. |
| Passwords and secrets | Never create, store, request, or hard-code a persistent password. Use IAM roles and short-lived credentials. Stop if a persistent password is required. Report it as the blocker. Never put keys or tokens in files, logs, or commit messages. |
| Commits | Make small commits after each green step. Use an imperative subject under 72 characters. Explain what, why, and test evidence in the body. |
| Working style | Use non-interactive commands. Use `timeout` on long commands. Send long output to a log. Stop after two failed fixes. Say what you tried. |
| Dated rules | Put a stamp of the form `YYYY-MM-DD HH:MM TZ` at the end of every rule Cline writes or changes in `AGENTS.md`, a rules file or a steering file. A rule is a line that says what must, should or never be done, such as a `must`, `never` or `always` line. An index entry, a description or a list of child folders or files is no rule and gets no stamp. Where the repository's own rules forbid dated text (say, a date-refusing check), Cline leaves the stamp out and says so in its last message; this exception to the Precedence section lets the repository's rule win. The stamp says when the rule was added or last confirmed by you, and Cline takes the time from `date`. When Cline reads a rule, it uses the stamp to say that the rule looks stale or conflicts with your current goals or a newer rule, and it proposes the update. It changes, re-stamps or removes a rule only after you confirm. A rule without a stamp is undated, not stale. This is text in your file, so there is no setting: edit it or delete the section. The session sets no time zone, so stamps are in UTC unless your rules name a zone. |
| Checks | Never add a marker, comment or setting whose job is to make a check pass a line it refused. A marker that the repository documents for a case, such as a false positive or a plain fact, is used for that case only. When a check refuses a sentence, Cline rewrites the sentence so it passes or leaves it out, and says in its last message which check refused which sentence. The scanner rule of the environment section still applies: a false positive of a scanner is excused in the form the repository already uses. |
| Commit identity | Commit with the identity the session's git already has, which `git config user.name` and `git config user.email` show. Never set another for the repository's commits: no `-c user.name=` or `-c user.email=`, no `GIT_AUTHOR_*` or `GIT_COMMITTER_*` variable, and no `git config` change of `user.name` or `user.email`. A test may give a scratch repository it creates its own identity. The harness sets the identity (see [What is in the zip](#what-is-in-the-zip)), so the rule does not name it. |
| Delivery | Says which files a delivery refuses. A delivery to a repository refuses a run that adds or changes a file under `.github/workflows/` or a root `buildspec.yml`: the run ends blocked and delivers nothing, and Cline holds such a change back under `.ham/held-back/`. A zip run takes such files, and Cline names each one it adds in its last message. The rule ends by saying that the first words of the run, when the harness wrote them, say which of the two the run is. No delivery takes a change to the engine's own hooks, plugins and agents. Every delivery scans the run's `.ham/` records, so Cline describes a key-like value there (a hash, a model id beside a key name) and never pastes it. |
| Environment of the cloud session | Says what the session has: Docker through a Podman socket with the one image `postgres:16`, Python, Node, Go, Corretto with Maven and Rust, and the package proxy for installs. Asks Cline to keep the proxy address out of committed files, to leave `distributionSha256Sum` out of the Maven wrapper, and to start PostgreSQL and RabbitMQ with `ham-services`. For Rust, it asks Cline to build and test only the crate it changed and to run the whole workspace once at the end, and it gives the budget for build output: a few GiB, one test binary at a time on a large project, a long build started once in the background and read through its log, and a command that removes stale output when the folder passes 3 GiB. It points Cline at `ham-research search` for the web when research is on, and says the command answers `research is off for this run` when it is off. It asks Cline to read a page with `ham-research fetch`, because its own web fetch tool cannot reach the web from the session and waits 30 seconds, and to report a fetch that answers `disabled` or `no_key` as NOT RUN. It asks Cline to run the repository's own check command before the last commit and to say in the last message what it ran and what it did not run. It asks Cline to run the check command after every change, even when only documents or comments changed, because the checks read documents too. When the check command stops on a missing path or an unwritable folder, it asks Cline to read the script's header and the documents that name it for a setting that moves the folder (a log, temp or work folder variable, or a quick flag), and to run it again with that setting. It asks Cline to report a step that still cannot run as NOT RUN, with the reason it saw. It asks Cline to write a scanner or linter suppression comment (`nosec`, `nosemgrep`, `noqa`, `eslint-disable`, `#[allow]`) in the form the repository already uses, copied from an existing one of the same scanner, and to prefer a code change that needs none. Before the last commit, it also asks Cline to list what the repository already excuses together with the reasons, one line per rule id, to read them, to check its diff for the patterns they describe (a call, an attribute, a string built by hand), and to add the same suppression in the same form, with its own reason, where its code does the same; a reason shows which lines a rule fires on. If its skills include a scanner kit (see "The scanner kit"), it asks Cline to run the kit on the changed files before the last commit, to fix what it prints or excuse a false positive in the repository's own form, and to put a `KIT-NOT-RUN` line into the last message as NOT RUN, with its reason. It asks Cline to search the repository with `rg`. It names what the session cannot reach and what to use instead: outbound network access is limited to the package proxy and the search tool, so `curl` and other web requests time out and Cline is asked not to probe the network; page fetch is off on a stage without a search key; the host is aarch64, so an x86-64 binary does not run; and the session has no browser, so Cline is asked to install none and to use tests with stand-ins (a fake server, a stubbed client, jsdom), reporting a check that needs a real browser as NOT RUN. |

### Checks before Cline starts

Each rule travels with its sha256.
The text is checked in three places:

- `ham`
- `control-api`, the service
- `agentd`, the session program

Before any model call, `agentd` asks Cline for its rule list.
It compares that list with the files it placed.

A missing or different rule ends the run before the prompt.
A repository rule with the same file name can shadow your rule.
That also ends the run before the prompt.

The label is "Cline did not start".
The outcome is `stopped_setup_failed`.

```bash
ham rules init
ham rules edit
ham rules show
ham "..." --s3-only --direct --rules ./team-rules
ham "..." --s3-only --direct --no-rules
```
### Rules and skills on each engine

Your rules in `~/.config/ham/rules` go with each run for both engines.
Your skills in `~/.config/ham/skills` go with each run for both engines.
agentd places them read-only in a folder the engine cannot write.
Cline lists them with its own rules and skills commands.
OpenCode reads them through a session configuration the harness writes.
The harness checks that the files are on disk before the first model call.
A rule or skill you write once works on both engines.

When it ships, a run on Codex will differ from a run on Cline or OpenCode in four ways:

- Codex reads no file of your repository as instructions, because the harness marks the work tree as untrusted for every Codex run. The harness copies your repository's root `AGENTS.md` into Codex's own instructions after your rules in `~/.config/ham/rules`, as it stood when the session started. Nested `AGENTS.md` files do not reach Codex, and a root `AGENTS.md` over 64 KiB is left out.
- A session that is lost to a machine change starts a new Codex conversation from the copy of your work. The files are kept; the conversation is not.
- The harness gives each Codex conversation a fixed title before the first prompt, so Codex makes no model call of its own to name it.
- Codex has no command time limit: neither the default of 600 seconds nor your `commands.timeout_seconds` stops a command that hangs. The run says so once in a notice. The tool-idle limit still ends a call that sends nothing.

### The lifecycle pack, skills and follow-up runs

The lifecycle pack is a written development flow.
It contains a contract, the rule file `10-lifecycle.md`.
The pack also contains eight skills.

A skill is a folder containing `SKILL.md`.
It can also contain scripts and reference files.

The eight skills are:

- `lifecycle-research`
- `lifecycle-context`
- `lifecycle-tdd`
- `lifecycle-build-test`
- `lifecycle-loop`
- `lifecycle-delivery`
- `lifecycle-check`
- `lifecycle-adr`

Each of the first seven belongs to a step of the contract.
`lifecycle-adr` belongs to no step: Cline opens it when the repository keeps architecture decision records (see “Architecture decision records”).

Cline reads the name and the description of every installed skill when a session starts.
The model sees that list on every request.
Cline opens a skill's instructions, the body of `SKILL.md`, only when the request matches the skill's description.
It then calls its `skills` tool.
Scripts and reference files open only when the instructions ask for them.

The names and descriptions of the eight pack skills total about 2,900 characters.
That is about 730 tokens by character count.
Cline's documentation gives about 100 tokens per installed skill, which is about 800 for eight.
A rule stays in every prompt in full.
The pack's rule file, `10-lifecycle.md`, is 9,155 bytes (about 2,300 tokens) in its default `auto` text, 6,989 bytes (about 1,700 tokens) in the `full` text and 4,592 bytes (about 1,100 tokens) in the `quick` text (see “Choosing a flow”).
`--skills-as-rules` puts the eight skill bodies into every prompt as rules: about 33,000 characters, or about 8,300 tokens by character count.
That is why the pack installs its skills as skills.

#### Install the pack

`ham rules init` installs the whole pack.
It installs the contract as the rule `10-lifecycle.md` and the eight skills in `~/.config/ham/skills/`.

| Command | Files written |
| --- | --- |
| `ham rules init` | `00-my-rules.md`, `continue.md`, `review.md`, `10-lifecycle.md`, and the eight skills in `~/.config/ham/skills/` |
| `ham rules init --skills` | The same as `ham rules init` |
| `ham rules init --no-skills` | `00-my-rules.md`, `continue.md`, `review.md`, and `10-lifecycle.md` |
| `ham rules init --pack none` | Only the default rules, the nudge file and the review file |
| `ham rules init --skills-as-rules` | The four files of `--no-skills`, and eight always-on rule files, one per skill body, but no skills folder |

`00-my-rules.md` is written only in an empty rules folder.
`ham rules init` replaces `00-my-rules.md` when it still holds exactly an earlier default that came with `ham`, because nobody edited it.
The output says `updated` and `(was an earlier default; not edited by you)`.
A file you changed by even one line is kept, and the output says `edited by you; not changed` and prints the sha256 of the current default.
A rules folder that holds only your own files gets no default.
Run `ham rules init` once after you update `ham` to receive a new default.
The current default tells Cline to search the repository with `rg` (ripgrep) first.
It also tells Cline not to put `distributionSha256Sum` in the Maven wrapper properties file (`maven-wrapper.properties`): on a machine without `unzip`, the Maven wrapper downloads the tar.gz, and the pinned checksum of the zip then stops the build.
`continue.md` is the nudge file, and `review.md` is the review file (see “review.md and the review round”).
The installer keeps a file you edited.
A file that is already there is kept, unless it is the default rules file, the review file or a pack file that you never edited and that a newer version replaced.
`00-my-rules.md` and `review.md` are replaced when they still hold exactly an earlier default.
A pack file that still holds exactly the text of an earlier pack version is replaced by the current text.
Nobody edited such a file, so nothing of yours is lost.
The output says `updated` and names the pack version that the old text came from, for example `updated lifecycle-delivery/SKILL.md (was pack 1.0.7; not edited by you)`.
Run `ham rules init` once after you update `ham` to receive the new pack files.
Change a file by even one line and the installer keeps it from then on.
For a rule file you edited, the command prints the `sha256` of the pack's text.
You can run the command again whenever you like.
A skill file you deleted is written again.
The output has one line per skill that says created or kept.
It names each skill file it replaced, and each skill file you edited with the words that it was not changed.
A run sends every skill in `~/.config/ham/skills/`, your own skills included.

The always-on skill files run from `21-lifecycle-research.md` to `28-lifecycle-adr.md`.
They cost prompt tokens on every turn.
You can use `--skills` and `--skills-as-rules` together.
Either option alone selects the lifecycle pack.
Either option with `--pack none` gives a usage error.
`--skills` with `--no-skills` also gives a usage error.

Nothing is written if installation would exceed 100 rule files.
`ham rules init --skills` writes nothing if `~/.config/ham/skills` is a symbolic link.
A bare `ham rules init` installs the contract and the rules in that case, leaves the link alone and says why.

A run takes at most 32 skills in all, your own included.
The pack uses 8, so 24 skills of your own fit beside it.
When your skills folder already holds 25 or more skills of your own, a bare `ham rules init` installs the contract as usual and leaves the skills folder as it is.
The output names your skills and says how to make room.
`ham rules init --skills` in the same situation stops with exit code 1 and writes nothing.
`ham rules init --no-skills` installs the contract alone, whatever the folder holds.

If the folder holds more than 32 skills when a run starts, ham stops before it sends anything.
This happens, for example, when you add skills after the install.
The message gives the number of skills in the folder, how many are the pack's and how many are yours, and it names yours and the folder.
You have two ways out.
Remove the skill folders you do not need, or start the run with `--no-skills` to send none.

#### Choosing a flow

The contract comes in three texts.
The setting `run.lifecycle_flow` picks the one that `ham rules init` installs as the rule `10-lifecycle.md`.

| Value | What is installed | What Cline does |
| --- | --- | --- |
| `auto` (the default) | A flow statement, the quick path and the eight steps | Cline chooses a flow before it starts |
| `full` | The eight steps | Cline follows the eight steps on every task |
| `quick` | The quick path | Cline follows the quick path on every task |

The eight steps are the full flow.
They write a goal card, research notes, a context index, red records and a run log into the repository, and they run a self-check at the end.
The self-check reads the repository's history a line at a time, so its own memory follows the longest line of a file in the history, not the size of the history.
Use them for a new project, for a feature across modules and for work with an open design question.

The quick path is for a bounded fix, a small change or a doc edit in an established repository.
A repository is established when it had commits and an `AGENTS.md` or a README before the first change.
The quick path writes no records: no card, no log, no red records, no notes and no index.
When the self-check runs on the quick path, it judges the tests kept (`LC-4`) on the run's own commits only: the commits after `--base`, else after the commit the clone's reflog shows before its first commit. A test file that an earlier commit deleted is not counted, and with no base known the check reads `NA`.
When the self-check knows where the run started (the `Base commit:` line of the goal card, `--base`, or the reflog on the quick path), `LC-4` lets the run remove assertions it added itself (the same line in the same file), without new ones to make up the count (issue 1288). It fails when the count ends below the level at the base, or when it fell from the run's peak by removing assertions the run did not add. A commit that replaces an assertion of the base with a new one, or a removal of a base assertion before the run's own additions, is not detected, as before. Its PASS line then names the level at the base and the run's peak, for example `5 assertion(s) now (2 at the base, peak 7)`. With no base known, any fall from the peak fails.
A test that cannot run in the session because a tool is missing may skip itself with a skip call (`skipTest(`, `pytest.skip(` or `t.Skip(`) whose own message starts `NOT RUN:`, as in `NOT RUN: <command> - <reason>`, right after an added line that finds the tool missing: `if shutil.which("make") is None:` and then `self.skipTest("NOT RUN: make - make is not installed")` on the next line. The message may be given as `reason=`, which `skipTest` and `pytest.skip` take (`pytest.skip(reason="NOT RUN: ...")`), or as `msg=`, the keyword of older pytest versions (`pytest.skip(msg="NOT RUN: ...")`). The message stays on the call's line, and the guard is the added line right before it. The lookup is `which(`, `command -v`, `exec.LookPath(` or `os.LookPath(`, tested for None, empty, an error or a non-zero exit. `LC-4` names such a call in its PASS line. Any other added skip fails `LC-4`: one with the words in a comment or after the call, `t.SkipNow()`, a call without that guard line (also one that switches off a test of the base), and every skip mark or decorator.
The rules and the `lifecycle-check` skill run the self-check by its exact path: `python3 "${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/lifecycle_check.py"`. In a run, `HAMH_ENGINE_CONFIG_ROOT` names the folder where the service placed the run's skills, outside your repository. Without it, the path is the pack installed in your repository. A copy of the script anywhere else is not the run's, so a repository that holds a checker of its own does not change which one runs. When the run's skills include `lifecycle-check`, the first prompt also starts with one line that gives the placed script's full path, before your text.
Cline reads the `AGENTS.md` files on the path to the files it will change and reproduces the problem first.
For each behaviour it changes or adds, it writes a test and watches it fail for the problem's reason before it writes the fix.
While it works it runs focused tests only.
After its last edit it runs every check of the repository once, including the repository's check script, and reads the output.
It updates the nearest `AGENTS.md` and the docs its change makes untrue, checks that every path it wrote exists, commits only the files the task needs and never skips the repository's commit checks.
Cline commits the test and the fix together, and the message of that commit ends with a blank line and then, as its very last line, `Flow: quick`.
Its last message quotes the failing line of each new test, lists every command with its exit code and the level at which it saw the result, and says what it did not run or did not do.

Under `auto`, Cline takes the quick path only for that kind of work.
A new project or its scaffold, a feature across modules, a new dependency, module or public interface, and an open design or protocol question take the eight steps.
When Cline is unsure it takes the eight steps.
The message of its final commit ends with a blank line and then, as its very last line, `Flow: quick` or `Flow: full`, for the path Cline took.
A quick task that grows into the eight steps ends with `Flow: full`.
Git reads that last line as a trailer, so `git log --format='%(trailers:key=Flow,valueonly)'` in the delivered clone prints `quick` or `full` for each commit that carries it.
The line records what Cline said it did.
At the end of the run the harness reads it, from the commits of the run or, failing that, from the first line of Cline's last message, and records the word: `quick`, `full`, or `none` when the run declared neither.
The newest commit of the run that carries the line counts: a later commit without it, such as a repair of the review round, does not change the word, and a commit from before the run never counts.
`ham pull`, `ham watch` and the delivery card of the terminal app show it as a `Flow` row, `ham pull --json` has it as `flow`, and EVIDENCE.md and `evidence/direct.json` (`summary.flow`) carry it.
The harness does not check the line, and no label, outcome or setting depends on it.
A text cannot make Cline sort every task correctly.
If you want the same flow on every task, set `full` or `quick`.
With `quick`, a task that is larger than a quick task still runs on the quick path, and Cline says so in its last message.

The eight steps and the quick path also ask Cline to say what the work took.
On the eight steps Cline writes its own forecast on the goal card before the work: the card's `TIME-BOUND` line starts with `Estimate: <N> cycles.`
A cycle is one change followed by a full test run.
Each message that ends a prompt is then asked to say "Estimate <N> cycles; the work took <M>."
A run answers more than one prompt: the work, then a goal question or a review.
The quick path writes no card and gives no forecast: each message that ends a prompt is asked to say "The work took <M> cycles."
In the `auto` text that sentence says it is for the quick path only, so a run that took the eight steps gives the estimate sentence alone.
With the records off, a run of the eight steps writes no card, and the `lifecycle-loop` skill asks it for "The work took <M> cycles." and for no estimate.
Without the skills nothing asks such a run for a sentence about the cycles.
The estimate is a forecast and nothing more.
The harness reads none of these lines, no run ends at a number, and the estimate never makes a run done.

The last of the eight steps runs the self-check script `lifecycle_check.py` of the `lifecycle-check` skill.
The step gives one command for it: `python3 "${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/lifecycle_check.py"`. The variable `HAMH_ENGINE_CONFIG_ROOT` names the run's skills folder in every run, and without it the path is the `lifecycle-check` skill under `.agents/skills` in a repository that installed the pack itself.
The `lifecycle-check` skill gives the self-check and the scanner kit the same one path.
A run cannot list `/`, so the step asks for no search of the disk, and a copy of the script anywhere else is not the run's.

All three texts carry one more rule, for work that lives outside the repository.
An item that needs another repository, a deployment, credentials or a person is not a blocker.
Cline does not search for it and changes nothing outside the repository.
It does every part it can, then writes one line per item in its last message: `NOT DONE: <item> - <why>; <what someone must do>`.
A check it did not run is `NOT RUN: <command> - <reason>`, never a pass.
A missing tool that stops only some checks, or a check the session cannot run, is no blocker and no failure.
Cline commits the change, runs the checks that can run, writes a `NOT RUN` line in its last message for each check the tool stops, and finishes.
The goal is complete for the part that can be done.
`BLOCKED:` is kept for work inside the repository that cannot go on: a stall, a needed persistent password, or a missing tool without which no part of the change can be made and proved.

All three texts also carry seven rules for proving work.
To say that a failure was already there, Cline runs the same command in a clean worktree of the base commit and compares the names of the failing tests, never the counts.
It does not use `git stash` for this, because `git stash` leaves untracked files in place.
After it changes a file, it searches the repository for the file's name and for what it defines, including scripts and fixtures that copy the file alone, and runs the tests of those users.
When it corrects a statement, it searches again for the exact phrase and for the same claim in other words.
In an established repository it adds no top-level folder and no root index row unless you ask for it.
A new test must fail with the symptom you reported.
Since pack 1.29.0 a test that a run adds must pass in a copy of the repository with no `.ham` records and no git history: it reads no record, checks out or names no other commit of the repository, and keeps its golden values in committed files.
A run that takes more than about five minutes starts in the background with its output in a file under `/tmp`.
Its command empties a second file first, the end file, and the exit code goes into that file after the command has returned, however the command ends.
The job runs in a process group of its own, so it goes on when the command that started it has ended.
Cline does the next independent step meanwhile and reads the output when it needs the result.
When nothing else is left, it waits for the end file with one command, never with a loop of short calls.
The command ends when the run ends, or at its own bound (`timeout ${HAMH_WAIT_S:-100}`).
The session sets the bound under the time one command may take: 240 seconds with the default command time limit, less with a shorter one.
While the end file is empty, Cline sends the same command again.
If the job is gone and left no exit code, the command ends at once and prints `JOB-GONE`, and Cline reads the output file.
When the output file stops growing, Cline reads it and checks that the job still runs.
A second job at the same time gets file names of its own.

To change the flow, set the key and install again:

```bash
ham config set run.lifecycle_flow quick
ham rules init
```

`ham rules init` replaces `10-lifecycle.md` when it holds exactly a text of the pack that nobody edited, whether an earlier pack version or another flow of this one.
The output says `updated` and names the source, for example `updated ~/.config/ham/rules/10-lifecycle.md (was pack 1.4.0, flow auto; not edited by you)`.
A file you edited is kept, and the output prints the sha256 of the text the setting asks for.
`ham rules init` prints one `flow` line that names the text and the command that changes it.
`ham config set` and `ham rules init` refuse any other value and name the three words.
A `config.toml` with an error, a bad `run.lifecycle_flow` among them, stops `ham rules init` before it writes anything, and the message lists the problems; `ham config check` shows them and `ham config edit` opens the file.
`ham lifecycle init <dir>` always copies the `auto` text as the repository's `AGENTS.md`.
The Settings screen has the row `Lifecycle flow`; Enter goes to the next value.

#### Install into a repository

`ham lifecycle init <dir>` copies the contract as `AGENTS.md`.
It copies the skills into `.agents/skills/`.
It creates the folder if missing.
A file that is already there is kept, also when it holds an earlier pack text, because every file in a repository is the repository's.

With `--kiro`, it also links `.kiro/skills` to `.agents/skills`.
Existing files stay in place.
A repository's own `AGENTS.md` stays unchanged.
The command says that the contract is not in that file.

To check that the install is complete, run `python3 <dir>/.agents/skills/lifecycle-check/scripts/lifecycle_check.py --structure --repo <dir>`.
It needs no git and no run records.
It prints `LIFECYCLE-STRUCTURE PASS` when the contract and the seven step skills are there; it does not look for `lifecycle-adr`.
It is not the self-check that a run makes before its last message.

A link where a pack file belongs causes an error.
Nothing is written through that link.
`--json` prints one record.

`ham lifecycle story <file>` is the pack's other command: it says which parts of a story for a run are missing (see "Writing a story for a run").

#### Send skills with a run

A run sends skills found in `~/.config/ham/skills/<name>/`.
`--skills <dir>` selects another folder.
Hidden files are skipped.

A symbolic link inside a skill is refused.
A device inside a skill is refused.
A file without UTF-8 text is refused.
A linked skill folder is followed.
A linked rules file is also followed.

`--no-skills` sends no skills.
`--no-rules` sends none of your files.
That includes skills.

`ham rules show` lists skills with their digests.
An unreadable skill stops the run before anything is sent.

The lifecycle pack contains eight skills: `lifecycle-research`, `lifecycle-context`, `lifecycle-tdd`, `lifecycle-build-test`, `lifecycle-loop`, `lifecycle-delivery`, `lifecycle-check` and `lifecycle-adr`.
The prefix "lifecycle-" belongs to this pack.
ham, the TUI and CLI client, checks this when reading skills.
This covers `~/.config/ham/skills` and the folder named by `--skills`.
Your own skills cannot use other names starting with "lifecycle-".
For example, ham refuses `lifecycle-notes`.
ham stops before sending anything.
The message names the refused skill.
It also lists the eight pack names.
It tells you to rename the skill folder.
It also tells you to change the name line in `SKILL.md`.
The eight pack names remain free to use.
You can edit an installed pack skill's files.
The run then records a digest different from the pack's digest.
Similar names remain yours: `lifecycle` without a hyphen, `lifecycle2-x`, and `my-lifecycle-a`.
Only ham checks the reserved prefix.
The control plane does not check it.

#### Skill limits

These limits apply in ham, the control plane, and the agent.

| Item | Limit |
| --- | --- |
| Skills | At most 32 |
| Files per skill | No limit |
| Size of a file | No limit; the whole request must fit (see "Limits" at the end of this guide) |
| Skill name | At most 64 bytes |
| File path | At most 255 bytes |
| `description` | At most 1,024 characters |

Skill names use lowercase letters, digits, and single hyphens.
A file and folder cannot share the same path.
For example, a skill cannot hold the file `SKILL.md` and also a file inside a folder named `SKILL.md`.

`SKILL.md` starts with a line of three hyphens.
Next comes frontmatter, a header between three-hyphen lines.
Another line of three hyphens ends the header.
A body follows that line.
The body must not be empty.

The `name` value must match the folder name.
The `description` value must contain text.

Both values can use plain text.
Both can use single or double quotes without a backslash.
Only `description` can use a `>` or `|` block.
Text containing a colon and a space needs quotes.

Lists, anchors, and tags are refused.
Other keys are ignored.

A request breaking these rules receives a 400.
The response names the skill and file.
It never includes the content.

#### See the skills of a run

The run's agent places skills read-only beside your rules.
This happens before the first prompt.
The agent then posts one event listing each skill.
The event includes each name, SHA-256 digest, file count, and bytes.
The event contains no skill text.

The run screen shows a folded card after the agents card.
Its title is "skills · 3 placed".
The number is the count of skills.
Before delivery, press Shift-Tab to select the last block.
Press Space to open the card.

The open card shows one row per skill.
Each row shows the name and "sha256".
It shows the first 12 digits of the digest.
These match the digits printed by `ham rules show`.
The row also shows the file count and bytes.
For example:

```text
lifecycle-tdd  sha256 1a2b3c4d5e6f  1 file, 1,203 bytes
```

Two sentences follow the rows.
The first says the skills are placed read-only.
It also says Cline, the coding agent, loads skills matching a task's description.
The second reports whether Cline listed every skill before the first prompt.
It includes the time taken in milliseconds.
For example:

```text
Cline listed all 3 before it started (82 ms)
```

Some builds cannot provide Cline's skills list.
The second sentence then says skills were placed but not listed.

The card shows a row for every skill, up to the 32 a run carries.
If an event lists more, it adds the line "and N more".

The conversation shows one line.
For example:

```text
Skills: 3 placed (lifecycle-research, lifecycle-check, my-skill).
```

In line mode, `ham watch` prints the same card once.
Its heading is "Skills placed for this run:".
`ham watch --json` lists skills in the "skills" member.
Each entry contains `name`, `sha256`, `files`, and `bytes`.
The `sha256` value contains all 64 digits.
The "skillsPreflight" member contains `{ran, ms}`.
Runs without skills have neither member.

The card reports which skills were placed and whether Cline's list showed them.

#### Start a follow-up run

`ham continue <runId> '<prompt>'` starts a new run from delivered code.
The earlier run must be finished.

The new run starts at the earlier run's delivered head.
Its full history travels with that code.

A follow-up of a run that reported done starts without that run's lifecycle records in the work tree.
Before the first prompt, the harness makes one commit of its own on the delivered head: `harness: earlier request's records removed from the work tree`.
The commit takes out every file under `.ham/lifecycle` and `.ham/research` that only runs wrote: the goal card, the run log, the red records, the research notes and any script a run kept there.
Cline then finds no goal card of the earlier request at the path where it looks for the card of the new task.
Nothing is lost.
The records are in the commit before that one: `git show <that commit>^:.ham/lifecycle/GOAL.md` prints the earlier card.
The commit's message, which Cline can read in the history, lists the path of each file it took out, a script a run kept there among them.
With more than 50 files it names the first 50 and gives the total, and `git show --name-only <that commit>` lists them all.
`git show <that commit>^:<path>` prints one of them as the earlier run left it.
A path that the message lists in double quotes holds a control character such as a line feed, a line or paragraph separator (U+2028, U+2029) or a direction mark (U+202A to U+202E, U+2066 to U+2069), written as an escape; it cannot be pasted as it stands.
`git show --name-only -z <that commit>` lists it with the real character, and `git show <that commit>^:<path>` prints it when `<path>` holds that character in place of the escape, as the message's last line says.
They are also in the earlier run's zip (`ham pull <earlier runId>`) and in its clone (`ham clone <earlier runId>`).
You see the commit in the history of the new run's code and in its pull request, where the earlier records show as removed files.
Its author and committer dates are those of its parent, the earlier run's last commit, so that every session of the run makes the same commit.
It is therefore dated before the new run began, and `git log --since=<start of the run>` leaves it out.
Merging that pull request takes those files off the target branch.
A third request's commit takes out the second request's records, and the first request's records are one step further back in the history.
A follow-up that changes no file still delivers a tree without the earlier records.
The context index under `.ham/context`, `.ham/records` and `.ham/test-command` always stay.

The records stay where they are in these cases:

- The earlier run did not report done, so its label starts with "Cline stopped". The task is still open, and `ham continue <runId> 'carry on'` finds that task's own goal card.
- `ham resume`. A resumed run is the same request going on.
- A file under `.ham/lifecycle` or `.ham/research` that you committed yourself, also when Cline changed it later, renamed it there or moved it there from another folder.
- A records folder that `.ham/records` names. The earlier records stay there, and Cline may take the earlier goal card for its own, as before.
- A tree in which the step cannot be made safely: a submodule or more than 1,000 files under the two folders. The run goes on with the records in place.
- A repository whose attributes convert line endings, or apply another filter, to the records. The files in the work tree then differ from what git stored, and the harness leaves them alone.
- Records that are switched off in `.ham/records`, and a file name under the two folders that is no UTF-8 text.
- Records in the folder of an earlier release when taking them out would leave that folder without content.
- The service could not read how the earlier run ended. The follow-up starts all the same, and the records stay.
- `run.remove_earlier_records` set to off: `ham config set run.remove_earlier_records off`.

When the records stay because of the tree, the log of the run's worker says why in one line that starts `direct turn earlier records: not removed:`.
The person who runs the stage can read that log.

A follow-up of a run that reported done that only adds what was missed starts without the earlier card too, so name what was missed in your prompt.

The earlier run's branch does not travel.
The new run goes where the earlier run went: the same CodeCommit repository, with a pull request, or a zip alone for an `s3-only` run.
That includes a run made with `--new-repo`.
`--repo cc:<name>` or `--s3-only` on the line chooses the target yourself (see "Typing /continue").

The server checks that the earlier run belongs to you.
It checks that the run has finished.
It also checks that the run delivered code.

| Earlier run or bundle | Response |
| --- | --- |
| Another person's run | "not found" |
| Missing run | "not found" |
| Run still active | `409 run-active` |
| Run delivered no code | `409 no-delivered-head` |
| Bundle cannot be read | `422 delivered-head-unreadable` |

Rules and skills travel as they do for any run.
These options also work:

- `--model`
- `--rules`
- `--no-rules`
- `--skills`
- `--no-skills`
- `--continue`
- `--test-command`
- `--input-wait`
- `--goal`, `--research`, `--no-research`, `--allow-third-party` and `--attach` (see "Options for one run")

Without a prompt, a terminal opens `$VISUAL` or `$EDITOR`.
Outside a terminal, omitting the prompt gives a usage error.
That error happens before anything is sent.

To start a new run from the earlier run's branch without `ham continue`, add `--base harness/<runId>` to a start with `--repo cc:<name>`.
The pull request of such a run targets that branch, so it lists only the run's own commits, and its description names the branch and the commit the run started from. The same holds for any branch other than `main` that a run starts from.
When that branch no longer exists, or no longer holds the commit the run started from, the pull request targets `main` and a comment on it says why; it then also lists the branch's commits that `main` does not have.
With `ham config set run.pr_into_base off` the pull request targets `main` as well, and its description says so.
A pull request aimed at the earlier run's branch merges into that branch. When the earlier run's pull request is already merged when the new run delivers, by any merge strategy, the new pull request targets `main`, and a comment on it says why. After a squash merge the earlier run's commits are not in the history of `main`, so the new pull request lists their changes again; the comment says so, and their content is already in `main`. For a run that `ham continue` started, the description of the pull request says so too. When the earlier pull request is merged after the new one was opened, change the new one's target to `main`, or continue the earlier run with `ham continue <runId>` instead, which follows the earlier pull request.

Cline receives the prompt exactly as you typed it, after the harness's short block on how the run delivers.
Nothing about the earlier run is added to that prompt.
The history that Cline reads shows the one commit of the harness, and its message lists the earlier records it took out and says where they are.
The pull request of the follow-up names that commit and says that it holds those removals. The session summary counts its changed files from that commit, and the `Measured from` row of `EVIDENCE.md` names it. The summary names both commits: `git.baseSha` is the commit it counts from, and `git.runBaseSha` is the run's base, the Base of `EVIDENCE.md`.

#### An earlier run's records in a new run

A new run can start on a tree that holds an earlier run's goal card, and has no link to the earlier run: a run on a branch into which an earlier run's pull request was merged, or a run started with `--base harness/<runId>`.
Before the first prompt the harness then makes the same commit a follow-up gets, `harness: earlier request's records removed from the work tree`, on the head the run starts on.
It takes out every file under `.ham/lifecycle` and `.ham/research` that only runs wrote, so Cline does not take the earlier card for the card of the new task.
Its message says that the repository holds records that earlier runs wrote, and that `git show <that commit>^:<path>` prints one.
The DOX starter is not written in such a run: the earlier runs' tree already holds their docs, and the commit is the run's base, as the starter would be.
Nothing is lost: the records are in the commit before that one.

Who committed a file decides whether it goes, as in a follow-up:

- A squash merge is a commit of the person who made it, so its files are that person's and stay. A card that came in by a squash merge stays where it is, and Cline may take it for its own.
- A merge commit that carries the run's records unchanged from the run's branch changes nothing of them, so they are still files only runs wrote, and they go. A file the person changed while merging is the person's and stays.
- A file under the two folders that you committed yourself stays.

`run.remove_earlier_records = false` leaves the records in place in such a run too.
When the head holds no records, nothing happens and the log of the run's worker says nothing about them.

### Architecture decision records

A team can keep many architecture decision records, more than anyone remembers.
The lifecycle pack's skill `lifecycle-adr` lets a run consult the records that apply to its change and cite them.
The records stay out of your rules: a rule is in every prompt, and a skill opens only when the task needs it.

The skill tells Cline to:

1. Read the index first: one line per record with its id, title, status, date, successor and the paths it governs.
2. Choose the records whose paths, components or subject the change touches, and open only those.
3. Skip a superseded record and cite the record that replaced it. A deprecated record applies to nothing.
4. Name a conflict before writing the code, and propose an exception instead of changing a record your request did not ask to change.

Each entry has this form, followed by `Missing knowledge:` lines for the questions no record answers:

```text
- DEC-7 (accepted, v2) section Decision: applies
- DEC-9 (accepted, v1) section Consequences: conflict
Missing knowledge: who owns the retry budget of the payment client?
```

The section reports consultation only.
The skill tells Cline never to call the change verified or compliant, and the harness never labels the result that way: an engineer still judges whether the change follows the decisions.

#### Export a light index

When the records live outside the repository, export a light index and attach it to the run.
The index is read-only material for the run: it sits in `HAMH_ATTACHMENTS_DIR`, outside the repository, and is never committed.

Records in a Markdown format with a YAML front block, such as Open Knowledge Format, carry the fields in `key: value` lines between two `---` lines.
This script reads `id`, `title`, `status`, `date`, `superseded-by`, `paths` and `description` from each record of a folder and prints one table row per record:

```python
import pathlib
import sys

KEYS = ("id", "title", "status", "date", "superseded-by", "paths", "description")
rows = ["| id | title | status | date | superseded-by | paths | summary |", "| --- | --- | --- | --- | --- | --- | --- |"]
for path in sorted(pathlib.Path(sys.argv[1]).glob("*.md")):
    text = path.read_text(encoding="utf-8")
    if not text.startswith("---\n"):
        continue
    front = text[4:].split("\n---\n", 1)[0]
    meta = {k.strip(): v.strip() for k, v in (ln.split(":", 1) for ln in front.splitlines() if ":" in ln)}
    rows.append("| " + " | ".join(meta.get(k) or "-" for k in KEYS) + " |")
print("\n".join(rows))
```

Save it as `adr_index.py` outside the repository and run it on the folder of your records, then start the run with the index:

```bash
python3 adr_index.py <folder of your records> > adr-index.md
wc -c adr-index.md
ham "<your request>" --direct --attach adr-index.md
```

A record whose front block names its fields differently needs the names in `KEYS` changed; a value that holds a `|` needs it written `\|`.
`wc -c` gives the size in bytes, and a quarter of that is a rough count of tokens.
The twelve records of this repository's fixture give 2,441 bytes, about 51 tokens per record, so 140 records come to about 7,000 tokens, within the 5,000 to 8,000 tokens the design expects.
Keep `adr-index.md` out of the repository: add it to no commit, and export it again when the records change.

#### Measure the consultation

It also reports the words verified and compliant where the section uses them.

Name each zip after its case, such as `CR-07.zip` or `CR-07-<runId>.zip`; a zip with another name is matched by the request its prompt holds. `fixtures/adr-repo/` holds a small service with twelve records and
twenty change requests labelled by a written rule; those labels stand in until your senior engineers label your own past changes in the same form. The score measures which records a run cited, not whether the
change follows them.

### Review runs

A review run reads the change that a delivered run made and writes a report on it.
It changes no file of the project.
Start one with:

```bash
ham continue <runId> --review ['<text>'] [options]
```

`ham` first reads the run's head route.
It takes the head the run delivered and the base of the delivery's change record: the commit the run started from, or git's empty tree for a run that started from nothing.
It then sends one start, bound to those two commits:

- The target is a zip alone. `--s3-only` is accepted, `--repo cc:<name>` is refused, and `--new-repo` is no option of `ham continue`. A review run never writes a branch of any repository, opens no pull request, merges nothing and publishes nothing; it delivers its report in a zip in the stage's bucket.
- `continueFrom` names the run and its delivered head, so the service refuses the start (HTTP 409) when that head is no longer the run's delivered head.
- The review round of the run is off.
- The prompt starts with a fixed text of `ham`. Its first line names the run, the base and the proposed head: `Review of run <runId>: base <base>, proposed head <head>.` The rest asks the coding agent to read `git diff <base> <head>`, to write `review/FINDINGS.md` under the headings `Files and lines examined`, `Findings`, `Evidence` and `Coverage gaps`, and to change no other file. Your text follows after a blank line; research questions in it are answered under the same headings. Without text, the fixed text is the whole prompt and no editor opens.
- The other options of a run work as they do for any follow-up. `--test-command <file>` has the clean-checkout test report run your commands on the head the review run delivers; that head holds the code under review.

With `--json`, the start line has `targetSource` `review`, or `flag` when you gave `--s3-only`.
A run whose delivery has no change record cannot be bound to a base: `ham` says so and starts nothing.
An error of the head route stops the start the same way.
`--review` on a new run, and `--review` given twice, are usage errors.

The review run starts at the proposed head.
When the run under review reported done, the harness's first commit takes that run's lifecycle records out of the work tree (see "Start a follow-up run"); the fixed text tells the coding agent to read them with `git show <head>:<path>`.
The review run is a run of its own, with its own session credentials, on the stage's Bedrock route like every run.

#### Fetch the report

```bash
ham pull <reviewRunId> --artifact findings
```

The command reads the review run, its head route and its zip, or its partial zip when it has no zip.
It writes two files into the download folder, beside the zip:

- `<reviewRunId>-FINDINGS.md`: the report as the run delivered it.
- `<reviewRunId>-findings.json`: the record, schema `ham-review-findings` version 1.

The record holds:

| Member | What it holds |
| --- | --- |
| `reviewer` | The review run's id, its engine and its model, from the summary in `evidence/direct.json` |
| `reviewedRunId` | The run under review, from the first line of the review run's prompt; it must be the run the review run continues |
| `baseSha`, `proposedHeadSha` | The two commits of that line: the diff the review is bound to |
| `reviewHeadSha` | The head the review run delivered |
| `digests` | `requestSha256` (the stored request, from the summary), `findingsSha256` (the report) and `zipSha256` (the zip) |
| `headings` | Which of the four headings the report holds and which it lacks |
| `changedOutsideFindings` | The paths the review run changed outside `review/` and `.ham/`; the review run's change record compares from the head it started on |
| `testReport`, `coverage` | The summary of the clean-checkout test report, or a line that says none ran |
| `complete`, `gaps` | Whether the report is whole, and one sentence for each thing that is missing |
| `note` | A fixed sentence: the record is evidence for your own review and is no approval |

The record and the output carry no download link.
`--json` prints the record.
The exit code is 0 only when the report exists, holds the four headings and nothing outside `review/` and `.ham/` changed.
It is 1 when the report is missing (`ham pull <reviewRunId> --snapshot` then downloads the latest saved copy of the run's work), lacks a heading, the run changed another path, the change record cannot be read, or a read failed; `ham` names the reason in one sentence and still writes what it could.
It is 2 for a run that is not a review run: its prompt does not start with that first line, or names another run than the one it continues. It is 2 as well for a word that is no run id; the id names the two files, and nothing is read or written.

#### Who accepts the change

The record is evidence, and it is no approval. A missing or partial report never counts as approval. Claude Code and Codex can still review and research themselves, without a review run. Ordinary runs and follow-ups work as before.

### Long runs, paused runs and resume

A session lasts at most 8 hours. A run that is still working when its session nears that limit does not stop. The service saves the work, starts a new session from it and gives the new Cline the task, the messages you sent to the run that were delivered before, the state of the repository and the last message of the Cline before. The service supplies the messages from its message ledger. Cline receives them as your own words, like the task. They appear in the order you sent them. Text that you typed with an answer to a question is not one of these messages. A new session does not receive that text. Each message has a label that marks delivery in an earlier session. The new session carries at most 16,384 bytes of message text and at most 100 messages. It leaves out the oldest messages first when they do not fit. Cline sees how many messages were left out. The newest message always stays. When the newest message alone is longer than the bound, it keeps its start and its end. An older message that does not fit is left out, together with every message before it. A long older message is not shortened to make it fit. The new Cline receives a message that `ham` shows as `may have reached Cline` after the delivered messages, as your own words. A line says that the earlier session may or may not have read it. The new Cline does not receive a message that `ham` shows as `held`. The service keeps it until you confirm or withdraw it. The service sends neither kind again automatically. You can use `x` to send a message again. Cline may then read it twice. When the service runs an earlier release or gives no answer after three questions, the new Cline receives the record the earlier session kept in the run's storage. Cline receives that record as quoted data, like the last message of the Cline before. The record gives no instruction. The first prompt tells Cline about the fallback. The person who runs your stage can make new sessions use only the quoted record with the worker variable `AGENTD_MESSAGES_EARLIER=record`, set for the whole stage when the stage is deployed. After a failed request, the prompt warns that messages may be missing even if the record holds no messages. In that case, send a message again if something you asked for in it is still missing. The same holds when the service starts a new session after one it lost. The run keeps its id, its zip and its events. The delivery card and `ham runs --json` show which session the run is in.

The service says how each session ended that was not lost. `ham watch` prints one line when a session reaches the session time limit and hands over, for example "Session 1 reached the session time limit of 27,900 seconds (7 hours 45 minutes) at 19:45 UTC and handed over: session 2 starts from its final copy." The run screen's conversation shows the same line. The run card of a run that used more than one session has one `Ended` row for each of the newest three sessions that handed over: `Ended     session 1: 12:00 to 19:45 UTC, the session time limit (27,900 s); session 2 started from its final copy`. `ham watch --json` adds `sessionList` once a session of the run has ended: one object per session, with `session`, `startedAt`, `endedAt`, `reason`, `limitS` for a session that reached the time limit, `then`, `nextSession` and `from`. The `reason` is `time-limit`, `engine-stop` (the engine ended the run), `run-time` (the run used its total time), `no-progress`, `cancel`, `restore-failed`, `session-lost` (the session handed over but no next session could start, so the run ended) or `lost`. The two words differ: `session-lost` is a hand-over whose next session could not start, and `lost` is a session that was lost. A finished run of one session carries one object. A lost session keeps its own line and its `Lost` row, and its object in `sessionList` reads `lost` with its `cause`. The member is named `sessionList` because `sessions` stays the count of the engine's fresh sessions. A stage of an earlier release writes no such word, and a `ham` of an earlier release shows nothing for it. `ham runs --json` does not list the sessions yet.

**A lost session.** The worker of a session sends the service a heartbeat every 60 seconds. A session that sends no heartbeat for 600 seconds is lost: the service starts a new session, and the run goes on. The new session starts from the files the service read back from the lost session's own storage when its checks leave no doubt, and from the last saved copy of the work otherwise. A session that starts from the saved copy lacks the file changes after that copy. Files the service read back and did not use stay in the stage's bucket: `ham pull <runId> --read-back <n>` downloads them. The conversation of the lost session is gone as well: the new Cline gets your task, the state of the repository and a record of the messages you sent to the run that were delivered. A session lost before any copy was saved starts again from the files the run started with, unless the service uses the files it read back. After 3 lost sessions in a row the run ends `stalled`, and the service delivers the files it read back when it chose them, and the last saved copy otherwise. The service delivers that copy itself, and no session takes part in the delivery: `ham runs` then lists the run as `stalled (delivered)`, and `ham pr <runId>` names its pull request when it has one. It ends the same way after one lost session whose storage the service read back nearly full (see "Your work is kept"). The outcome is then "Cline stopped: the session was lost", and the detail names what was delivered: the last saved snapshot and the time it was taken, or the files the service read back from the session's storage. A saved copy can come from the middle of an edit, so the detail also says how many files of the delivered copy differ from the engine's last commit and names the first of them, and `EVIDENCE.md` in the zip lists them under "The delivered copy". The section "Your work is kept" says what the read of a session's storage adds and when it is not used. A run that ends with nothing saved ends `blocked` and delivers no zip.

When the worker of a session says that its session was asked to end, the run screen shows `session asked to end` beside the status, and the status block says when, what is true about the copies of the work, and what the service does next: "The service calls the session lost at the latest when it has received no heartbeat from it for 600 seconds, and then starts a new session when the run has time left." After your cancel is recorded, the sentence ends "you stopped the run, so no new session starts and the run ends" instead; when the session would be the third lost in a row, it ends "it would be lost session 3 in a row, so the run would end". This sentence comes before the notice of a silence below, which follows two and a half minutes after the last event.

`ham` tells you while this happens. A worker writes an event at least once a minute while its session lives, except while the run waits for your answer to a question: a waiting session writes none, and `ham` does not call it silent. When two of these in a row are missing, and half a minute more has passed, the run screen and `ham watch` say since when the run has written no event and what the service does next: "No event from the run's session since <time> (<age>). When the service receives no heartbeat from a session for 600 seconds, it starts a new session from the last saved copy (saved <time>) when the run has time left; file changes after that copy are lost." The service says at the start of a run whether it reads a stopped session's storage back for that run. When it does, the notice says that instead and calls nothing lost: "No event from the run's session since <time> (<age>). When the service receives no heartbeat from a session for 600 seconds, it reads the session's storage back and starts a new session when the run has time left: from the files it read back when its checks leave no doubt, and from the last saved copy (saved <time>) otherwise." A run with `run.recover_after_stop` off, a run on Instances compute and a run on a stage of an earlier release get the first notice: no storage is read back for them. When losing the session would end the run (it would be the third in a row), the notice says that instead, and it names a delivery only when the run has saved a copy. After your cancel is recorded, the notice says that no new session starts: "No event from the run's session since <time> (<age>). When the service receives no heartbeat from a session for 600 seconds, the service calls the session lost. You stopped the run at <time>, so no new session starts: the run ends and the service delivers the files it read back from the session's storage when its checks leave no doubt, and otherwise the last saved copy, if the run saved one." For a run whose storage the service does not read back, the notice names only the last saved copy if the run saved one. If that run saved no copy, the notice says that the run has saved no copy that the service could deliver. When the service has marked the session lost, they say which session starts and from which copy: "Session 1 was lost: the service received no heartbeat from it for 600 seconds (the last one came at <time>). Session 2 starts from the copy saved at <time>; file changes after that copy are lost." What the service found in the session's storage is in the notice of the lost session. When the next session starts from the files read back, it reads: "Session 1 was asked to end from outside at <time>. Session 2 starts from the files the service read back from session 1's storage after it ended. They hold what was written and closed up to about a second before the end; a file that was still being written may lack its last lines." For a session that went silent, the last sentence reads "They are the files that storage held; files of the last seconds before the end can be missing, and a file that was still being written may lack its last lines." When the service read the storage back and did not use the files, the notice says why and names the command that downloads them: "Session 2 starts from the copy saved at <time>. The service read session 1's storage back and did not use it: a newer copy was saved while it read. Download the files read back with `ham pull <runId> --read-back 1`." The card's `Lost` row then ends "the storage was read back and not used; ham pull <runId> --read-back 1 downloads the files read back". The `Lost` row of a session that was asked to end names that request and the files the next session started from: `Lost      session 1: asked to end <time>; session 2 started from the files read back from session 1's storage`. The `Lost` row of a session that was lost after you stopped the run names the copy the run ended with: "the run ended with the files the service read back from session 1's storage" or "the run ended with the last saved copy". The card's `Saved` row of such a run says that `ham pull <runId> --snapshot` downloads the newer files the service read back. In `ham watch --json`, an entry of `lostSessions` whose run ends there says `"delivers": "copy"` for both; it also carries `readBackSession`, the session whose storage the delivered files were read back from, when the service delivers files read back. In `evidence/direct.json` of the zip, `headSource` is `snapshot` for both, and `readBack` is `true` for the files read back. The two notices name two different moments of the session. The first names its newest event that `ham` read. The second names the last heartbeat the service received, and the 600 seconds count from that one. The two can be about a minute apart. A question that was open when its session was lost is closed: the new session asks again when it needs your answer. The questions of a run are numbered in the order they were asked, across its sessions. Once the new session has started, the status block says so in the past tense for five minutes and then leaves the lost session to the conversation and the card. The past-tense sentence and the card's `Lost` row name the session's last heartbeat and the time the service called it lost, 600 seconds later. The conversation shows the service's sentence where it happened, and the card of the run keeps a `Lost` row. `ham watch --json` carries `lostSessions`, and `silentSince` while a session is silent. It carries `endRequestedAt`, the time of the worker's word that its session was asked to end, while that session is the run's session. A copy stored afterwards does not remove it. After the service has called the session lost, the fact is in `lostSessions`, and `endRequestedAt` is gone: its absence then does not mean that the request was withdrawn. A run whose worker is older than these notices shows the lost session and no notice of the silence before it. Your run stays `active` while its session does not answer. The run screen's title and the first line of its status block add the session's state after the run's status. They show `session asked to end` after the run says so. They show `session silent` once two events in a row are missing and half a minute more passes. They show `waiting for session 2` from when the service marks session 1 lost until session 2 starts. That can be a few seconds or less, so a screen that reads the run's events every few seconds may never show it; the line about the lost session stays. While the run says that a copy of the work is late or could not be saved and no copy has been stored since, they also show `copy late, last saved <time>` (`copy late, no copy saved yet` for a run that has saved none), after the session's state when both hold. A stored copy, the service's word that the session was lost, a new session or the end of the run takes the words away. The notice that the session was asked to end is no late copy: it shows `session asked to end`, and the copy words only when a late or failed copy came before it. See "Your work is kept" for what the words mean for the work. `ham runs` adds `cancel recorded` or `session silent since <time>` after the phase and `--json` carries `sessionGap`; `waiting for session <n>`, `session asked to end` and the copy words show only on the run screen and in the Runs screen's row of the run watched last (its STATUS cell says `copy late`, the note under the table the whole words), while the screen's last read of that run is younger than a silence. When a session writes events again after a silence, `ham watch` and a start command that follows your run print "The run's session answers again." They also print this when the session after a lost one starts.

A run has 24 hours in all unless you say otherwise. `ham config set run.max_run_hours 48` sets it for every run, from 1 to 720 hours. `--max-run-hours 48` sets it for one run, and the Options box of the New run screen takes the same flag. The flag wins over the file.

Two ends deliver the work and still leave the task open:

| Status | Exit code | What happened | Mark in the Runs list |
| --- | --- | --- | --- |
| `paused` | 11 | The run used its total time. | `=` in yellow |
| `stalled` | 16 | The model provider stopped the run (the outcome "Cline stopped: the model provider failed"), or the goal loop stopped the run for no progress and no file changed outside the run's own records, or Cline sent no output for the silence limit, or the run's last session was lost or could not restore the work of the one before and no new session started (the third in a row, no time left, or its storage was read back nearly full), or three sessions in a row changed nothing. | `~` in magenta |

The total time is the time of the whole run, counted from the start of its first session, and not all of it is work time. Each session keeps its last 15 minutes (900 seconds) to save the work and deliver it. Cline works for the time the run has left less those 15 minutes, and for at most 7 hours 45 minutes (27,900 seconds) in one session. With `--max-run-hours 1`, Cline works 45 minutes, and the run is paused about 45 minutes after it started. With the default of 24 hours, Cline works up to 23 hours 15 minutes in 3 full sessions, and a short fourth session follows only when 30 minutes or more are still left after them. A new session starts only while the time left gives it at least 15 minutes of work besides its own 15 minutes: a run with less than 30 minutes left is paused.

Both keep the code they delivered. `ham runs --json` shows `statusReason`, a code and a sentence, and `resumeMode`, which reads `follow_up`. The note line under the Runs table gives the reason and the session number of the selected run, counts the runs `R` would resume, and the filter finds both by their status word.

`ham resume <runId>` starts a new run from the code a paused or stalled run delivered. It sends the request that run was started with and adds a note to the prompt that says the run is a continuation. So a resumed run keeps the compute, model and settings of the run it resumes, and `ham resume` takes no `--compute`: `ham continue <runId> --compute instances` starts a follow-up run on the other kind of compute. A run that was started with a file of `--attach` that `ham` uploaded before the run started cannot be resumed: the service answers `409 uploads-not-carried`, and `ham continue <runId>` with the same `--attach` continues it from the code it delivered. When the stage's run list says how many files a run was started with that way, `ham resume --all`, `ham resume --dry-run` and `R` leave such a run before they ask and say why, and nothing is sent for it. `ham resume <runId> --dry-run` reads the run's status as well: for a run the service would refuse, such as a `complete` run, it prints `run <runId>: skipped:` and the service's own reason, in place of the line that it would start a follow-up run. A resumed run keeps the lifecycle records where they are, because it is the same request. The new run has its own total time. `ham resume --all` does this for every paused and stalled run in your list that no later run continues, four at a time, and prints one line per run: the new run id, or why that run did not start. `--dry-run` prints what would start and starts nothing. For each run it first names what that run delivered, its pull request when it has one and its zip (`ham pull <runId>` gets it), and then reads "would start a follow-up run, a new run billed like any run". When the run's events cannot be read, the first line says so with the reason, and that `ham pr <runId>` names its pull request if it has one and `ham pull <runId>` gets its zip. With `--json` the object carries `prUrl` and `zip`, or `deliveryUnread` when the run's events could not be read. With two backends or more ([Several backends](#several-backends)), every line of the dry run, including the skipped runs, names the backend of its run after the run id, for example `run <runId> on work: would start a follow-up run, a new run billed like any run` or `run <runId> on spare: skipped: <why>`, and each `--json` object has `backend`. With one backend the lines have no backend. Resuming the same run twice returns the run the first call started and never starts a second one. Each resumed run is billable like any new run.

In the terminal app, `R` on the Runs screen waits for the whole list and then asks one question that names how many runs it will resume and how many it leaves. Enter or `R` again, 0.3 seconds or more later, starts them, and Esc withdraws the question. On the screen of a run, `R` shows the preview of `/resume --all`, and `R` again starts it: it resumes every paused and stalled run in your list that no later run continues, and never the run on screen alone. The result panel names the command's exit code, `exit 0` when every run started. A run that the app resumed is not offered to `R` again until you close ham, also before the list shows its new run. The preview names how many runs that is before anything starts. The screen of a paused or stalled run names the key and what it resumes. When that run is the only one `R` would resume, its box title reads "Not available: run paused; Esc, then R resumes it" and its browse key line reads `R resume`. When your list holds three such runs, the title ends "Esc, then R resumes 3 runs" and the key line reads `R resume all`. When ham has not read your list of runs since the run stopped, for example when a run pauses while you watch it, the title ends "Esc, then R resumes all". The list is then read once more, and the title gives the count when it answers. To resume that run alone, type `/resume <runId>` in its box or run `ham resume <runId>`. A short line under the table reports what each run did, for example `resumed 1 of 2: 01K6A000 -> 01K6E000 · 01K6B000 not started`. When a run did not start, or ham switched the mode of provider data sharing for a run, a panel above that line shows the whole text: each line about the switch once, then each reason once with the runs it stopped. The next key closes the line and the panel. A run that did not start keeps its reason as a card titled `resume did not start` on its screen until a later resume of it starts or you close ham: the card is kept in memory only. The panel of `/resume --all` on a run's screen wraps its lines.

### Start a run later

A run can wait in the stage and start by itself: at a time you name, or when another run of yours has delivered. The stage holds the
run and starts it under its own roles, so your machine and your login are not needed when it starts.

```bash
ham "Add a health check" --s3-only --direct --start-at 2027-01-05T09:00:00Z
ham "Write the release notes" --s3-only --direct --after 01K6A0000000000000000000S7
```

- `--start-at <time>` takes a time like `2027-01-05T09:00:00Z` or `2027-01-05T02:00-07:00`: a date, `T`, a time, then `Z` or an offset
  such as `-07:00`. The time must be later than now and at most 364 days ahead. `ham` sends the stage the same moment written with `Z`.
- `--after <runId>` names a run of yours. The new run starts only when that run has delivered with the outcome that its engine reported
  done, such as "Cline reported done": the engine ended its turn with a message and the harness counted a changed file. The stage reads
  that outcome from the harness's own record of how the run ended. If that run delivered with any other outcome, for example "Cline
  stopped: the harness ended the run (...)" or "Cline stopped: the run reached its time limit", the new run does not start: it ends
  blocked, and its reason reads `did not start: run <runId> ended with the outcome <label>`. `ham runs`, `ham runs --json`
  (`statusReason`) and the Runs screen show that reason. The status and phase of the run it waited for stay as they were. If that run ends without delivering (`blocked`,
  `cleared`, `usage_limited` or `budget_limited`), or you cancel it, the new run does not start either: it ends blocked, and its reason
  begins with `did not start:` and names the run. Runs can wait one behind another: a run that never started counts as a run that did
  not deliver for the run behind it.
- With several backends (see [Several backends](#several-backends)), a run with `--after <runId>` starts on the backend that holds that run,
  and a `--backend` that names another backend is refused before anything is sent.
- `ham runs` lists a waiting run as `active (held)` with what it waits for: `waits to start at 2027-01-05T09:00:00Z`, `waits to start when run <runId> delivers`, or `waits for the stage's update (since <time>)`. A run that never started is listed as `blocked`, or as `cleared` when you cancelled it, with what it waited for: `did not start (waited for <time>)`, `did not start (waited for run <runId>)`, or `did not start (waited for the stage's update)`. `ham runs --json` carries the run's own condition as `startWhen` while it waits and after it ends without starting; a run the stage queued for its update carries the time of its start there. It carries `updateWaitSince` while the run waits for the update and after it ends without starting. A run that has started carries neither member. While a run waits, `ham runs --json` writes its `phase` as `held` and its `status` stays `active`; a run that never started keeps its stored phase. `ham watch <runId> --once --json` carries no `startWhen` and writes the stored phase, `planning`.
- A held run waits for the update if its start time comes or the run it waits for delivers while the stage is closed for the update.
- The runway line at the end of `ham runs` counts each held run from what it waits for, so it shows how long your queue lasts; see [The runway of your queue](#the-runway-of-your-queue). When the runway is below `run.runway_ask_hours` (24 hours by default), the next line asks for more work and names the run to start behind with `--after`.
- `ham cancel <runId>` ends a waiting run, and nothing starts.
- `ham say <runId> '<text>' --next` corrects a waiting run without a cancel that loses its place (issue 1257): the stage stores the
  message, and the coding agent gets it with the run's first prompt. See "A message to a run that waits to start" under `ham say`.
- When the run it waits for delivers, the stage starts the waiting run at once, as part of that delivery (issue 1205), unless a deploy
  holds the stage. While the run it waits for still works, the stage also looks again every 120 seconds for about the first 23 hours of
  the wait, and about once an hour after that. These looks start a run that the delivery did not start, for example after a failed call,
  so such a run starts within about two minutes of the delivery for the first 23 hours, and within about an hour after that. A run that
  waits behind runs that wait for a time sleeps until that time.
- The stage holds a run that waits for another for at least 730 hours of work by the runs before it, more than `--max-run-hours` allows
  one run; runs that wait one behind another share that time. A hold lasts at most one year, a wait for a time included, and a long
  outage of the stage can end it sooner. A run whose hold ends before it could start is blocked, and its reason begins `did not start:`.
- A run that waits for another does not continue from that run's code: give it its own target. To go on from the code of a run, use
  `ham continue` once that run has delivered.
- A stage of an older release cannot hold a run. `ham` says so, sends nothing more, and names the two ways out: start the run without
  `--start-at` and `--after`, or update the stage with `ham update`.

### Repeating runs

A run can repeat on a clock with nobody present: every day, every week, or every few hours. Each time the stage starts a run of the
series, it then holds the next one, so the series goes on without your machine or your login.

```bash
ham "Run the nightly dependency audit" --s3-only --direct --every day --start-at 2027-01-05T02:00:00Z
ham "Refresh the price table" --s3-only --direct --every 12h --until 2027-03-01T00:00:00Z
```

- `--every <interval>` takes `day`, `week`, or a whole number of hours from 1 to 720 written with `h`, such as `12h`. Anything else
  stops `ham` before it sends anything, with `--every takes day, week or a whole number of hours from 1 to 720 such as 12h`.
- The first run starts at `--start-at` (the forms of [Start a run later](#start-a-run-later)), else one interval from now. Each later
  run starts on the same clock: the first start plus a whole number of intervals.
- `--until <time>` takes the forms of `--start-at` and ends the series: the stage holds no run whose time is after it. The run whose
  next time would be after it is the last run of the series. `--until` needs `--every`, and it must be later than now and later than
  the first start.
- `--every` cannot be given with `--after`: a series repeats on a clock, and a run that waits for another run has no clock.
- `ham continue <runId> [<text>]` takes `--every` and `--until` too, with the same rules: the follow-up is the first run of a series, and `ham` sends the schedule in the follow-up's request as it does for a new run.
- `--every` takes only `--attach` files that fit in the request. A file that would go up as an upload before the run starts is kept
  under the first run alone, so no later run of the series could read it: `ham` stops before it sends anything, with `--attach
  "<file>" does not fit in the request and goes up as an upload before the run starts, which a series cannot bring to its next run; a
  run with --every takes only files that fit in the request`. A stage refuses such a start too (409 `uploads-not-carried`), and
  nothing starts.
- A series without `--until` goes on until you cancel its waiting run. Each run of it is a run of its own and is billed as one. The
  stage holds the next run when a run starts, whatever that run then does, so runs of one series overlap when a run lasts longer
  than the interval.
- Every run of a series is a run of its own with the same request: the same prompt, target, model and settings. Each one delivers
  as a run started at its time would. A run of the series that blocks does not stop the series: the next run was held when that
  run started.
- `ham runs` lists the waiting run of a series as `active (held)` with `waits to start at 2027-01-06T02:00:00Z · repeats every day`:
  what it waits for, then `repeats every <interval>`, and ` until <time>` when the series has an end. The Runs screen of the
  terminal app shows the same words in the note line of the selected run. A run of the series that has started reads like any run.
  `ham runs --json` carries the schedule as `schedule` (`firstAt`, `everyS`, `until`), the first run of the series as `scheduledFrom`
  on every later run, and `seriesId` on every run of the series: the id of its first run.
- `ham cancel <runId>` of the waiting run stops the series: that run ends `cleared`, and the stage starts no further run of the
  series. The command adds the line `The series of run <runId> is stopped: the stage starts no further run of it.`, and `ham cancel
  --json` adds `"seriesStopped": true`. Both appear only when the run the cancel ended had not started: if the stage started it
  just before your cancel, it has already held the next run, and the command says nothing of the series; cancel the new waiting run
  then. The waiting run is the only run to cancel; a run of the series that already works can be cancelled like any run, and the
  next run stays held.
- A missed time: if the stage could not start a run at its time, for example because a deploy held the stage, the run starts once
  when the stage is open again, never once for each time it missed. The next run is then held for the next time on the clock after
  that start, so the series keeps its clock.
- If the stage cannot hold the next run (a write that fails, a role without the permission), the run whose start it was starts as
  planned and its events get one harness event of kind `series-stopped` that says why; the series then ends with that run. A next
  run that was written but whose hold could not start ends blocked with a reason that begins `did not start:`, so it is never listed
  as waiting. The last run of a series with `--until` gets the event `series-ended`, once. Both events carry the time the run was due
  on the clock, never the time of the next start.
- The next run of a series is listed with its prompt and model and found by a search, as any run you started.
- A stage that cannot start a run again on a clock (one of an older release, or one that knows the option and does not serve it yet)
  is answered with one sentence that names `ham update`, and nothing starts: `this stage predates repeating runs, so it cannot start
  this run again on a clock; start the run without --every, or update the stage (run ham update; ask the person who runs the stage if
  that is not you)`.
- A `ham` of an older release that cancels any run of a series that is still `active`, the waiting run or a run of it that already
  works, gets the stage's answer `this run starts again on a schedule and needs a newer ham to cancel; run ham update and ask
  again`, and nothing changes.

### The scanner kit

A coding session has no scanner of its own.
The repository's own scanner check can reject a delivery for a finding that the session never saw.
The scanner kit closes that gap.
It is the script `scanner_kit.py` in the `lifecycle-check` skill of the lifecycle pack.
It runs three checks on the files a run changed.
These are the pinned python and bash rules of semgrep 1.78.0, bandit (the python scanner of the repository's own check), and a secret-shape check.
A delivery can fail because a test contains a hardcoded all-interfaces address.
Bandit can find that address.
A URL with user:secret in a test can also cause rejection.
The secret-shape check can find that URL.
The session cannot otherwise see these findings.
The kit prints one line for each finding.
The default rules tell a run the exact command to start the scanner kit before the last commit, in the background with its output in a file.
Cline fixes what it prints, or excuses a false positive in the form the repository already uses.
For secret-shape findings in tests, build the value from pieces at run time.
You can also take the value from `${NAME}`.
The repository's tree scan flags a literal value.

The kit scans the python and shell files that changed since the commit the work started from.
It looks for that commit in this order and stops at the first source that has one:
- `--base REF` on the command line.
- The `Base commit:` line of the goal card. If that line names no commit, the kit prints a note and goes on to the next source.
- The history of HEAD in the repository (its reflog): the commit HEAD pointed to before the first commit made since the repository was cloned or fetched. If nothing is committed yet, that is HEAD itself, so only uncommitted work counts.
- The point where HEAD leaves its upstream branch, or `origin/HEAD`.
- Only when none of these exists, every python and shell file, with a note.
Uncommitted and untracked files always count.
The kit scans at most the 300 newest files when the base comes from the history, the upstream, or none at all, and prints a note.
You can also name files or folders to scan instead. Those paths replace all of the above.
The first call installs semgrep, the rules, and bandit in a virtual environment under the session's temp folder.
Bandit 1.8.3 has its own pip call.
A failed bandit install leaves semgrep working.
That first call can take from about half a minute to several minutes, so Cline starts it in the background.
The `lifecycle-check` skill gives the two commands.
The first empties `/tmp/kit.end` and starts the kit so that its shell writes the exit code into that file when it ends.
The second waits for that file with the same bound (`timeout ${HAMH_WAIT_S:-100}`) and shows the end of the kit's output.
While `/tmp/kit.end` is empty, Cline sends the second command again with the next number in the comment at its end.
It does not wait on the kit's process id.
Later calls reuse the environment and take seconds, so they run in the foreground.
The kit never writes inside the checkout.
The environment goes under `$TMPDIR`.
If that is not set or cannot be written, the kit uses `$XDG_CACHE_HOME` or the `.cache` folder of your home folder, and last the system temp folder.
A folder inside the repository is never used, and a `$TMPDIR` inside the repository gives a `KIT-NOT-RUN` line.
The default rules give Cline the full command, so a run needs no search of the disk to find the script.

Bandit scans python files and uses the repository's exclusions from `.bandit`.
It uses the repository's skip list, `B101`.
With shell files only, bandit is not called.
The secret-shape check runs on every scanned file.
It needs no package install.
It checks these four classes:

| Class | Meaning and example |
| --- | --- |
| `url-password` | Password inside a URL. For example, a test URL containing a username and password. |
| `secret-literal` | Secret value written directly. For example, a quoted password assigned to a password name. The value must have four characters or more. Shell values can also be unquoted. |
| `aws-key-id` | AWS access key identifier. For example, an identifier starting with AKIA or ASIA, followed by 16 upper-case letters or digits. |
| `private-key` | PEM private key header. For example, the opening header of a private key file. |

The URL check skips placeholders.
It also skips the user `aws`, used for short-lived package registry tokens.
The literal check skips placeholders, paths, URLs, other variable names, and prose.
Secret-shape messages never include the value.

| Line | Meaning |
| --- | --- |
| `KIT-AT` | The real path of the script that ran. It is the first line, also when the script was started through a link, so a later reader sees which copy ran. |
| `KIT-SCOPE` | The second line: `base=<8 characters of the commit>`, `via=<where the base came from: arg, card, reflog, merge-base, all or paths>` and `files=N`. Named paths and the all-files scan show `base=none`. |
| `KIT-FINDING` | One finding. It gives the file and line. Semgrep findings include the rule, severity, and the first 140 characters of the message. Bandit findings use `bandit/<test id>` and include severity. Secret-shape findings use `secret-shape/<class>` and have no severity. Findings are sorted together by file and line. At most 40 are shown. |
| `KIT-MORE` | Findings beyond the displayed 40. It counts the remaining findings. |
| `KIT-FINDINGS` | Findings and scanned file counts. It counts findings from all three checks. The exit code is 1. If a part could not run, the summary ends with `missing=<parts>`. |
| `KIT-PASS` | No finding in the scanned files. It covers all checks that ran. If a part could not run, the summary ends with `missing=<parts>`. |
| `KIT-LIMITS` | Checks that ran. It names the semgrep rules version, bandit version, and secret-shape check. It leaves out any part that did not run. Other repository scanners and tests remain outside its scope. |
| `KIT-NOTE` | Assumption or semgrep error, or `KIT-NOTE unchanged since base: <file>:<line> <rule>`: a finding on a line the work did not change since the base commit. Such a finding is not counted and sets no exit code. |
| `KIT-NOT-RUN` | A part could not run. The line uses `KIT-NOT-RUN <part>: <reason>`. It names semgrep or bandit, or both for a shared cause. The other parts still run. Secret-shape always runs. This line never changes the exit code. Cline logs it as NOT RUN and copies the line into its last message. |
| `KIT-OFF` | The kit is switched off. The switch `HAMH_SCANNER_KIT=off` is set. |

With a base commit, only a finding on a line the work added or changed counts. A file that is new since the base, or that git does not track, counts whole; named paths and the all-files scan count every finding.
A file that git takes for binary (a `-diff` attribute or a NUL byte) is compared as text, so its changed lines count the same way.
A file whose `filter` attribute names a clean filter that git's configuration defines (Git LFS and git-crypt set one) counts whole: git compares its cleaned content, not the file the scanners read.
A finding counts when any of its lines, from the first to the last the tool names, was added or changed.
The limit: a finding that a change elsewhere newly causes on an unchanged line, such as a deleted check before a call that stays, is shown as a note and not counted.
Each check with findings adds one hint line.
Semgrep and bandit explain how to fix or excuse the finding.
Secret-shape explains how to avoid a literal secret value in tests.
A pass exits 0.
Findings exit 1.
A usage error exits 2.

You change the default in one of these ways:

- Set `HAMH_SCANNER_KIT=off` in the environment where the script runs. It prints `KIT-OFF` and exits 0. `scanner_kit.py` reads `CAH_SCANNER_KIT` when `HAMH_SCANNER_KIT` is unset.
- Edit the skill files in `~/.config/ham/skills/lifecycle-check`. They belong to you, and `ham rules init` keeps a file you edited. Remove steps 7 to 12 of `SKILL.md`, or replace `scanner_kit.py` with a file of your own.
- Run `ham rules init --no-skills`, which installs the rule file without the skills, so a run does not carry the kit.

The semgrep rules are third-party content under the Semgrep Rules License v1.0.
They come from the open-source semgrep-rules repository at one pinned commit.
This repository does not contain the rules.
The package `hamh-semgrep-rules` carries them.
The build of `./setup.sh --full` and of `./setup.sh --update` publishes it to the stage's package repository in its `scanner-rules` phase.
For a stage that had no such build, the operator of the stage publishes it by hand, once (see [Publish the scanner kit's rules](#publish-the-scanner-kits-rules)).
The kit looks for `hamh-semgrep-rules` first and `cah-semgrep-rules` second.
The rules package remains at version 1.0.0.
Bandit uses version 1.8.3 from the repository's own scanner check.
The secret-shape check uses only the standard library.
Until the package is there, the kit prints a `KIT-NOT-RUN` line that names the failed install, and the run goes on.
The other parts still run.

#### Publish the scanner kit's rules

You publish the package yourself only for a stage that no runner build has served: one set up with `--build-on local`, or deployed with `scripts/deploy.sh` alone.
Publish it once per stage, and again when the pin in `security/scanner-kit.toml` changes.
No worker image change is needed: sessions install the package from the stage's package repository.

Run these commands in your clone. They need Python 3.8 or later and git, and the last one needs the AWS CLI:

```bash
python3 scripts/scanner_kit_rules.py build --out <folder>
python3 scripts/scanner_kit_rules.py publish --wheel <folder>/hamh_semgrep_rules-1.0.0-py3-none-any.whl
python3 scripts/scanner_kit_rules.py publish --wheel <folder>/hamh_semgrep_rules-1.0.0-py3-none-any.whl --apply
```

`build` fetches the pinned commit of the semgrep-rules repository from github.com over https, checks it against the pin and writes the package file.
The same inputs give the same file.
`publish` without `--apply` is a dry run: it prints the target and the package file and calls nothing.
The tool takes the stage's account, Region and AWS CLI profile from an account file, as the deploy scripts do.
Set `HAMH_ACCOUNTS_FILE` to the absolute path of that file.
After `./setup.sh --build-on local` it is `accounts-local.json` in the receipt folder, `~/.config/ham/setup/<stage account>/<stage-region>/`.
With `--apply` the tool checks that the profile belongs to that account and leaves a version that is already published alone.
It never replaces a published version with other bytes.
It stops when the AWS CLI history is on for the profile, because the history would record the upload token.

### Where the lifecycle records go

The lifecycle pack asks Cline to write records into your repository while it works.
They are the goal card (`GOAL.md`), the run log (`LOG.md`), the red records, the research notes and the context index (`INDEX.md`).
By default they sit in the hidden folder `.ham`: the card, the log and the red records in `.ham/lifecycle`, the notes in `.ham/research` and the index in `.ham/context`.
They sit beside `.ham/test-command`.
Cline commits them with the work, so the zip and the clone carry them.

A follow-up of a run that reported done starts with that run's records gone from `.ham/lifecycle` and `.ham/research` (see "Start a follow-up run").
The context index, `.ham/records` and `.ham/test-command` stay.
With a folder that `.ham/records` names, the earlier records stay in place, and Cline may take the earlier goal card for its own, as before.

The records are not in `docs`, because many repositories check their documents and reject a file under `docs` that they do not know.
Document checks that look at `docs` and at visible folders do not see `.ham`.
Pack versions before 1.2.0 put the records under `docs`.

You change the place in one file of your repository, `.ham/records`.
It is your file.
Commit it, so the setting travels with the code.
The first line that is not blank and does not start with `#` is the value.

| Value | What happens |
| --- | --- |
| No file, or no value line | The records sit in `.ham/lifecycle`, `.ham/research` and `.ham/context`, as above. |
| `.ham` | The same places. The file only says it in words. |
| `docs` | The records sit in the `lifecycle`, `research` and `context` folders under `docs`, where the pack put them before 1.2.0. Choose it when your documents are where reviewers look for the records. |
| Another folder, such as `project-records` | The folder takes the place of `.ham`. The records sit in its `lifecycle`, `research` and `context` folders. |
| `off` (any letter case) | Cline writes none of the records and says `records off` in its last message. |
| Anything else | A mistake. Cline writes no record and ends with a line that starts with `BLOCKED: .ham/records holds` and says what is wrong. |

A folder name may hold letters, digits, `.`, `_`, `-` and `/`, in at most 100 bytes.
It is relative to the repository.
It has no `..` part, no part that starts with `-`, no `.git` part and no leading `/`.
Trailing slashes are ignored.
The file holds at most 4,096 bytes and is read without following a link.
The `.ham` folder must not be a link.
Neither the harness nor Cline writes the file.

An example with a comment:

```text
# the records stay with the documents
docs
```

#### What follows the file

The skills and the rule of the pack follow it, so Cline writes the records where you said.
The harness follows it too:

- The clean-checkout test report reads the run log and the goal card from the folder you named. With `off` it reads neither and uses `.ham/test-command` and the files at the root of the tree.
- The recorded observation of the last log entry reads the log in that folder. With `off` it records nothing.
- The goal loop does not count the card, the log and the red records as progress, in the folder you named as in the default one. The research notes and the context index count as work.
- The self-check script `lifecycle_check.py` and the scorer of the validation runs read the same places. With a folder the script starts with the line `LAYOUT records in <folder> (from .ham/records)`. With `off` it starts with `LAYOUT records off (from .ham/records)`, prints `NA: records off` for LC-1, LC-2, LC-3, LC-5, LC-6 and the order part of LC-8, and runs the others. Without the file it reads `.ham` and prints no `LAYOUT` line. A value it cannot use gives an `ERROR` line, and the script ends with the code 2.

No reader looks in a second folder.
A log that an older run left in the `lifecycle` folder under `docs` is not read unless `.ham/records` says `docs`.
With `off` a run has no log and no goal card.
The test report then has fewer commands to read from, and the card shows no observation from the log.

#### When the repository checks its documents

The pack asks Cline to look for a document check in your repository.
It may be a script such as `check_docs` or `dox_lint`, a CI step, or a command that the root `AGENTS.md` or the README names.
Cline runs it after it writes the goal card and again before each commit that adds a record.
It also asks git, with `git check-ignore -q` on the card, whether your ignore rules hide the records.

When the check rejects a record file, or git ignores the records, Cline deletes the record files it wrote, keeps the work, and ends with `records not written: <the gate command or the ignore rule>`.
Cline does not edit the check, its allow list, an `AGENTS.md` under `docs` or `.gitignore` to make a record pass, and it does not force-add a record.
The pack asks for this and the harness enforces none of it.

#### After you update ham

Run `ham rules init`.
It brings the unedited pack files in `~/.config/ham` up to date, so your runs write the records into `.ham`.
A rule or skill file you edited stays as you left it, and `ham rules init` says so.
If it still names `docs` as the place, Cline writes the records there, and the harness reads `.ham` and finds none.
Say `docs` in `.ham/records`, or bring your edit up to date.

There is no `config.toml` key for the records.
The setting belongs to a repository, and `config.toml` belongs to a user.
The pack is version 1.2.0, and `ham rules init` brings an unedited earlier pack file up to date.

### DOX docs in every project

DOX is an open-source layout for `AGENTS.md` files.
Its source is https://github.com/agent0ai/dox, under the MIT License, copyright Agent Zero.
An `AGENTS.md` file is a plain Markdown file that gives coding agents the rules for a folder.
By default, every project a run delivers has a short DOX docs tree, and the run starts with its root file.
Before the first prompt, the harness writes the starter to the root `AGENTS.md`, writes the MIT notice of DOX to `THIRD-PARTY-NOTICES.md` and commits both.
Cline loads the root file from its first request, so the DOX rules apply from the first step of the run.
The root file holds the DOX rules and, once Cline has filled it in, the facts of the project.
A child doc in each top-level folder that holds files Cline wrote or changed says what that folder is for.
Cline keeps the tree current while it works, because the DOX rules in the root file ask for it, and completes and corrects it at the end, because `lifecycle-delivery`, the delivery skill of the lifecycle pack, asks for it.
The harness checks none of these files, sets no gate on them and adds no setting for them. Cline keeps the docs.
The DOX files set no rule about infrastructure and ask for no end-to-end test.
They limit nothing you ask Cline to build, infrastructure code and end-to-end tests included, in your prompt or with `ham continue`.
Your own root `AGENTS.md` stays as it is unless you ask for the DOX docs, and you can change or switch off the default.

#### What a delivered project holds

| File | What it holds |
| --- | --- |
| Child docs, `<folder>/AGENTS.md` | One for each top-level folder that holds files Cline wrote or changed, at any depth. One for each folder inside them that has a package manifest: `package.json`, `pyproject.toml`, `setup.py`, `go.mod`, `pom.xml`, `Cargo.toml`, `build.gradle` or `build.gradle.kts`. One for `docs/` that names the folders below it. Generated folders (`build`, `dist`, `target`, `node_modules`, `test-results`, `coverage`), hidden folders and manifest folders below a `fixtures` folder get none. Each doc has a title and then these headings in order: Purpose, Ownership, Local Contracts, Work Guidance, Verification and Child DOX Index. Purpose says what the folder is for. Ownership says what it owns and what its parent owns. Local Contracts lists the commands, inputs, outputs and files other code relies on. Verification gives the test command. Work Guidance starts empty. A doc with no children says `None.` under its Child DOX Index. |
| `THIRD-PARTY-NOTICES.md` | The MIT License text of DOX. The license asks every copy of the framework text to carry it. |

#### How the files get there

The delivery skill is step 7, deliver, of the lifecycle pack.
`ham rules init` writes it to `~/.config/ham/skills/lifecycle-delivery/` with two reference files in its `references` folder: the starter `dox-root.md` and the notice `dox-notice.md`.
The starter is a plain file that you can edit. Your copy is `~/.config/ham/skills/lifecycle-delivery/references/dox-root.md`.
A run sends the skills it finds there. At the start of the run, before the first prompt, the harness reads the starter and the notice from the request.
It writes the starter as the root `AGENTS.md`, and, when the starter holds the line `# DOX framework`, the notice as `THIRD-PARTY-NOTICES.md`.
A `THIRD-PARTY-NOTICES.md` that exists and does not name DOX gets the notice below its text. One that names DOX is left as it is.
It makes one commit, `harness: DOX starter`, on top of the head the run starts from.
Its author and committer dates are those of that head, so that every session of the run makes the same commit; it is therefore dated before the run began.
The text is your file, byte for byte. The harness interprets none of it, except for the first line `DOX off`.
The commit comes before the run's base commit is read.
The count of changed files, the label of a run that changed nothing and the review round measure from that commit, so the starter is never counted as Cline's work.
Your delivery compares with the head the repository had before that commit, so the pull request and the zip hold the starter's files unless Cline takes them out.
The harness tells Cline so. Right after its own sentences, the block on how the run delivers names in one sentence the starter commit, that head and the files the starter wrote.
The sentence says that the delivery compares with that head, that Cline puts the files back as they are there when your request or your rules forbid them, and that the goal card's Base commit stays the starter commit.
A starter file that Cline puts back as it was on that head is not counted as a change of the run.
The pull request of such a run says that the harness committed the DOX starter, or the removal of records that earlier runs wrote (see “An earlier run's records in a new run”), on top of the repository's head, names both commits and shows how to list the files that commit wrote or removed.
A run that Cline ends at once still shows no changes, and a run that stops at a limit, with `BLOCKED:` or at its time limit still delivers the root file.
The harness writes with plain Git objects, never through a link, and only in a checkout that no earlier invocation has worked in.
If it cannot write the starter safely, it leaves the project as it was and the run goes on without it. The delivery skill then writes the root at the end of the run, as it did before the harness wrote the starter.
Cline builds its rules text once for each prompt. A root `AGENTS.md` that exists when the session starts is in every request of it, and a root file that Cline creates during a run is not. That is why the harness writes the starter first.
While it works, Cline follows the DOX rules in the root file: it opens the `AGENTS.md` of a folder before it edits there and updates it after the edit.
The `# Project` paragraph of the starter asks Cline to replace it with the project part as soon as it knows how to make and check the project, and the build-and-test skill repeats it once the first build and tests have run.
Near the end of a run, before its last message, Cline opens the delivery skill and completes and corrects the tree.
It writes the project part when the paragraph is still the placeholder, writes `THIRD-PARTY-NOTICES.md` when it is missing, and writes the child docs and their index lines.
Cline copies a starter with `cat` when the harness has not written one, because the stage places skill files read-only, and a copy made with `cp` would keep that mode.
The skill never asks Cline to type the framework text. The text comes from the starter.
A run that goes on in several sessions saves the commit in the bundle that the next session restores, so every later session loads the root file from there and the harness writes no second commit.
Work is measured from the starter commit in each session.
A later run, `ham continue` for example, starts from the head the earlier run delivered, which holds the root file. The harness writes nothing at the start of such a run.
Cline does not load the `AGENTS.md` files of the folders below the root.
The index in the root file lists them, and the DOX rules in the root tell Cline to open the child doc of a folder before it edits there.
Cline usually follows a rule that exists only in a child doc, because the root file tells it to open that doc before it edits there; a model can skip that step.

#### When the project already has an AGENTS.md

Before the harness writes anything, it reads your request.
If the request says to write no `AGENTS.md` in the words of the pack's own self-check, such as `Write no AGENTS.md docs.`, `Do not create AGENTS.md.` or `Build it without an AGENTS.md.`, the harness writes no starter.
The harness reads your request for this and does not read your rule files. If your rules say to write no `AGENTS.md` docs, or name another docs layout, Cline follows them: it takes the starter out again before its last message and ends with `DOX not applied: as you asked`.
The block on how the run delivers names the files the starter wrote and the head the delivery compares with, so Cline's own check of what it changed sees them.
Then the harness reads the root file at the head the run starts from, and Cline reads the same file as it was at the Base commit of the goal card.
An `AGENTS.md` that Cline wrote earlier in the same run does not count as yours.
The harness checks the rows of this table in the order given, and Cline does the same with the root file that results.

| Root AGENTS.md at the start of the run | What the harness writes before the first prompt | What Cline does |
| --- | --- | --- |
| Holds the line `# DOX framework`, as after a delivery | Nothing. | Keeps the file and keeps the tree current. It updates the docs of what it changed and adds a doc for a new top-level folder. |
| First line is `# Development lifecycle`, as in a folder set up with `ham lifecycle init` | The starter below the lifecycle contract, with a blank line between, and the notice. | Keeps every line, fills the project part and keeps the tree current. `ham lifecycle init` also copies both reference files into the `references` folder of the `lifecycle-delivery` skill under `.agents/skills`. |
| None, an `AGENTS.md` with no text in it, or only a `CLAUDE.md`, a rules folder or another instruction file | The starter and the notice. | Fills the project part, writes the child docs and their index lines. In a repository that already had files, child docs go only to the folders Cline touched. It leaves the other instruction files alone. |
| Any other text, yours or from a project delivered before this default | Nothing. | Changes none of it and writes no child docs. It ends with `DOX not applied: your own AGENTS.md`. If your request asks for the DOX docs, Cline adds the starter below your text and keeps every line of yours. |
| A link or a folder named `AGENTS.md`, a tracked name that differs from it only in case, or a repository that ignores the file | Nothing. It never writes through a link and never forces an ignored file into the history. | Cline decides at the end of the run, as it did before the harness wrote the starter. |

Only the root `AGENTS.md` decides which row applies.
An `AGENTS.md` that you send with `--attach` is material for the request, not the root file.
The harness writes the starter and checks nothing after it. The skill asks for the other results, and the harness enforces none of them.
Check the result if the file matters to you.

#### Change it or switch it off

| I want to | Do this | What happens |
| --- | --- | --- |
| Keep my own `AGENTS.md` | Start the run from a repository whose root `AGENTS.md` is your own text: no `# DOX framework` line, and not the lifecycle contract (`--repo cc:<name>`). Do not ask for the DOX docs in the request. `ham continue` keeps it too. | The harness writes nothing. Cline changes none of it and writes no child docs. It ends with `DOX not applied: your own AGENTS.md`. |
| Skip the tree for one run | Say so in your request, for example `Write no AGENTS.md docs.`. On the first line of the request that sentence is left out of the pull request title, which then comes from the next line. Or start the run with `--no-skills`, which sends no skills, so the other seven skills of the pack stay home too. Or start it with `--no-rules`, which sends none of your files, skills included. | With the request, the harness writes no starter and Cline writes no `AGENTS.md`, neither the root file nor a child doc, and ends with `DOX not applied: as you asked`. The harness and the pack's self-check read only a request that names `AGENTS.md`, as `Write no AGENTS.md docs.` does, as a ban on the file; `DOX off` or `No docs` alone leaves the root file expected. A ban in other words reaches Cline, which takes the starter out again at the end of the run; a run that ends before that keeps it. With `--no-skills` or `--no-rules` the run sends no delivery skill, so there is no starter to write and Cline writes no docs tree, unless the repository holds the skill itself, as a folder set up with `ham lifecycle init` does. |
| Use my own default for every new project | Edit `~/.config/ham/skills/lifecycle-delivery/references/dox-root.md` and put your text in it. Keep a `# Project` heading in it: Cline fills the paragraph under that heading. `XDG_CONFIG_HOME` moves the folder. | The harness writes your file as the root, at the start of every run. `ham rules init` keeps an edited file and prints `kept lifecycle-delivery/references/dox-root.md (edited by you; not changed)`. If your file has no `# DOX framework` line, Cline writes no notice and no child docs, and later runs treat the root as your own (see the note under this table for a folder set up with `ham lifecycle init`). |
| Switch the tree off for every new project | Make the first line of that file `DOX off`. The rest of the file is ignored. | The harness writes no starter. Cline writes the project part alone at the end of the run, below any lines the root already keeps (the lifecycle contract or your text). It writes no framework, no child docs and no notice, and ends with `DOX off`. A project whose root already holds the framework keeps its tree. |
| Change the docs after delivery | Edit them like any file, or ask in `ham continue`. | `ham continue` keeps a root that holds `# DOX framework` and updates the docs of what it changes. |
| Remove the tree from a delivered project | Delete the child docs and the framework text of the root file. Keep the rest of the root file. | The root is then your own, and later runs leave it alone. If you delete the root file itself, the harness writes nothing at the start of the next follow-up run, and Cline writes the starter again at the end of it, unless the first line of the starter is `DOX off`. |
| Get the default on a machine that has the earlier pack | Run `ham rules init` once after you update `ham`. | The command replaces the unedited delivery skill of the earlier pack and prints an `updated` line, for example `updated lifecycle-delivery/SKILL.md (was pack 1.0.7; not edited by you)`. It creates the two reference files. A file you edited is kept. |

The skill also tells Cline to follow your rule files when they say to write no `AGENTS.md` docs or name another docs layout.
`--no-skills` leaves the rule file `10-lifecycle.md` in place and sends no skill.
`DOX off` is read whenever a root is started from the starter: there is no root file, the root is the lifecycle contract, or you asked for the DOX docs on a root of your own. The harness reads it at the start of a run, and Cline reads it at the end.
In a folder set up with `ham lifecycle init`, the root keeps the lifecycle contract as its first line.
If your starter has no `# DOX framework` line there, or `DOX off` is its first line, the skill's order of checks sends Cline back to the starter step in every later run, so avoid that combination in such a folder.

#### What Cline says at the end

| Line | When |
| --- | --- |
| `DOX: root and <n> child docs written, <m> updated` | The tree was written or kept current. The counts can be 0. |
| `DOX not applied: your own AGENTS.md` | The root file was yours and you did not ask for the DOX docs. |
| `DOX not applied: as you asked` | Your request or your rules said to write no docs or to use another layout. |
| `DOX not applied: starter not found` | Cline could not find `dox-root.md` in its skills. It wrote the project part alone. |
| `DOX off` | The first line of the starter was `DOX off`. |

The line stands outside the goal card and before any `BLOCKED:` line of the last message.
These are Cline's words. The harness does not check them, and they never change the outcome label.
Some runs end with none of these lines, for example when the delivery skill was not used.

#### What it costs

These figures are estimates at 4 bytes per token.
Cline puts the root `AGENTS.md` that exists when a prompt starts into the system prompt of every request of that prompt.
The starter alone is about 4,300 bytes and adds about 4,300 bytes, about 1,100 tokens. A root file of about 7 KB, the starter plus a 3 KB project part, adds about 7,100 bytes, about 1,800 tokens.
Five child index lines raise that to about 7,300 bytes.
A folder set up with `ham lifecycle init` has the lifecycle contract as its root. With the starter appended, that root adds about 17,200 bytes, about 4,300 tokens.
Because the harness writes the starter before the first prompt, every run pays this cost from its first request, unless the first line of the starter is `DOX off`.
A child doc of 15 to 25 lines is about 250 tokens, and a run pays that only when it opens the doc.
The delivery skill's `SKILL.md` is about 7,800 bytes, about 1,950 tokens, and Cline reads it once, near the end of the run.
The two reference files cost nothing unless Cline opens them.
The skill's description is 321 characters, about 80 tokens, and it is in the skill list on every request.

#### Check a delivered project

The tool prints one `DOX-RULE <name> PASS|FAIL|NA: <value>` line for each rule, one `DOX-SUMMARY` line and a last line `DOX-VERDICT PASS|FAIL|NA <mode>`.
The exit code is 0 for PASS or NA, 1 for FAIL and 2 for a usage error.
For a follow-up run, pass `--base-root <the root AGENTS.md the run started from>`.
For a project that had files before the run, pass `--base-has-files`.
A pass says the tree is well formed: the nine DOX headings in the root, each child doc listed in the index of its nearest parent doc, a doc in each top-level folder and each manifest folder, the six headings in order, and the notice file.
A pass does not say that the docs are true or that Cline read them.
The tool reads the tree, writes nothing and runs nothing from it.

### continue.md and nudges

The optional nudge file lives beside the config file:

`~/.config/ham/continue.md`

A nudge is another prompt sent after Cline stops without DONE.
The default file has this frontmatter and text:

```text
---
max_nudges: 0
---
Re-read my request. The harness keeps it, byte for byte, in the file $HAMH_TASK_FILE names; an item whose wording you lost is in that file. If anything is unmet, continue. If it is all done and the full tests pass, reply DONE and a summary.
```

`$HAMH_TASK_FILE` is the file in which the harness keeps your prompt (see "What the run keeps of your prompt and messages").
`ham rules init` creates `continue.md` where there is none, and replaces a `continue.md` that holds exactly an earlier default (you never edited it) with the current default; the line reads `updated <path> (was an earlier default; not edited by you)`. A file you edited is kept as it is.

With `max_nudges: 0`, nudges are off.
The session never sends the default nudge.

Setting `max_nudges` to 1 or more turns nudges on.
Cline must end a turn without saying DONE as a word.
The session then sends the nudge text as another prompt.
The number limits how many nudges it can send.

Nudging stops early after two prompts in a row leave files unchanged.
The original prompt counts as the first prompt.
The session never nudges after a cancel.

The file needs frontmatter with only the `max_nudges` key.
Its value must be a whole number; there is no upper limit.
Any other frontmatter key is refused.
The body must be nonempty. It has no size limit of its own.

Turning nudges on is your choice.
While the goal loop runs, the nudge is off. The loop sends its own follow-up prompts, and a nudge on top of them would be a second loop. The summary then shows the nudge as asked for and not used. With `--goal off`, or when the loop cannot start, the nudge goes out as it always did.
By default, the product leaves Cline's behaviour as it is.
The driver does not set Plan or Act mode.
Cline's `spawn_agent`, its sub-agent tool, stays on (see "Does a run use several agents?").

### review.md and the review round

The review file lives beside the config file:

`~/.config/ham/review.md`

When Cline ends a turn with a message and the harness counted at least one changed file, the harness sends one more prompt in the same session.
This prompt is the review round.
It asks Cline to review its own delivery as the maintainer who must merge it.
The harness fills in `{{base}}`, the commit the run started from, and `{{facts}}`, four lines it computed from the work tree:

- the changed files,
- the new top-level folders,
- the files under `.ham`,
- the untracked files.

The default prompt has six numbered points:

1. Scope: remove what the task did not need, and keep the lifecycle records under `.ham`. When the review changes code or tests, it updates each statement in those records that names a final commit, a test count or a result, or marks it as superseded and gives the new commit and counts.
2. Other users: search for stale copies of every changed name and claim, and run the tests of scripts that copy a changed script.
3. Clean base: make a scratch worktree of the starting commit outside the repository, run the repository's own checks there and here, and compare the names of the failing tests.
4. Red first: put the non-test files back to the starting commit in a second scratch worktree and run the new tests there. They must fail on an assertion about the reported problem. When the change has no non-test code file (only tests, docs or records), the new tests must fail on one mutant instead: one changed line of the code they pin, with the failing assertion quoted. A run of points 3 and 4 outside the work tree that the run log records gets the note `(at BASE)` after its command.
5. Every line the review rewrites needs a test that fails when it is reverted. A test of text in a data file or a document pins only what holds for every valid file, never its wording, and each new assertion must pass after every edit the repository's README or AGENTS.md documents for that file. Revert one change at a time in a scratch worktree that holds the work, never in the work tree, and run only the focused test command, never a script over the files, under the shell's `timeout` with a limit chosen from the time that command took on the unchanged work. The final message says the measured time and the limit; a try that reaches the limit is a NOT RUN line, never a pass.
6. Claims: prove each claim in the commit messages, docs and last message with a command, or remove it.

The default asks for a last message that states only what the engine ran and saw.
That message may end with any closing line that your run's rules ask of every message that ends a prompt.

The harness keeps both of Cline's messages.
When the round's turn ends with a message, or you cancel the run during the round, or the round fails after it changed files, Cline's last message before the round stays beside the round's last message, if any.
The pull request description and `EVIDENCE.md` quote it first, under the heading "Cline's message before the review round", and Cline's last message after it.
`summary.json` and `evidence/direct.json` keep it as `messageBeforeReview`.
When the round fails and changed no file, or the harness could not tell whether it did, the run keeps the turn before it, and that turn's message is the last message.
In a follow-up draft, Ctrl-L adds Cline's last message only; the message before the round is in the zip's `EVIDENCE.md`.

The default prompt sets the round no time of its own.
Cline runs the checks for the modules it touched and for the scripts, tests and callers that use them, and not the whole workspace of a large project.
Before its last message it runs the full tests of every package the review changed.
A check goes into its last message as a `NOT RUN` line only when the session cannot run it, such as a program or an access it lacks, or when a revert try of point 5 reaches the limit Cline chose for it.
The round runs under the run's own time limits; the harness enforces no limit of its own on the round, and `guard_minutes` (below) decides only whether the round starts.
When the review changes a file outside `.ham/`, the default asks Cline to run every check of the run's goal again on its final commit: the numbered MEASURABLE checks of the goal card, as the card's VERIFY runs them, when the run has one, even when a goal check builds or tests the whole workspace.
Its last message then holds a new VERIFY table for that commit, each check with its command, its exit code and its last output line, and a check is `NOT RUN` there only when the session cannot run it.

The scratch worktrees of points 3, 4 and 5 go under the session's temp folder, where `mktemp -d` puts them.
The harness tells git that the run's repository and everything under that temp folder are safe to work in, so git does not refuse a command inside such a worktree because of its owner.
It writes them as `safe.directory` into the engine's `~/.gitconfig`, beside the agent's global git identity, and puts no `GIT_` variable in the engine's environment.
A test that passes the whole environment to a git library, such as `.env(process.env)` with simple-git 4.1 or newer, which refuses `GIT_` variables it was not told to allow, works in a run as on your machine.
A command that sets its own `GIT_CONFIG_COUNT` keeps these folders; a command that names its own `HOME` or `GIT_CONFIG_GLOBAL` runs without them.
When the engine's home already holds a `.gitconfig`, from an earlier part of the run, the harness keeps that file as it is and git takes the safe folders from it.
A worktree placed anywhere else in the session, such as under `/tmp` or beside the repository (`../base`), can be refused by git with `detected dubious ownership`.
The lifecycle rule and its test-first skill give the same form for a clean worktree of the base commit, `git worktree add --detach "$(mktemp -d)/base" <base>`, and say to use it as written: in a run `mktemp -d` puts the worktree in the session's temp folder.
No setting switches this off.
To run one command with git's own owner check, tell the engine in your rules to start it with `git -c safe.directory=`, for example `git -c safe.directory= status`: the empty value clears git's list of safe folders for that command.

`ham rules init` writes the default file where there is none and keeps a file you edited.
Change it with `ham rules edit review`.
`ham rules init` replaces `review.md` when it still holds exactly an earlier default that came with `ham`, because nobody edited it.
The output says `updated` and `(was an earlier default; not edited by you)`.
Setup runs `ham rules init` at every setup and update, so an unedited review file gets the new default when a new version changes it.
A file you changed by even one character is kept as it is, and the output says `already there; not changed`.
`ham rules init` ends with an error and exit 1 when it cannot read `review.md`, or when the replacement of an unedited earlier default cannot be written into the file's folder.
The error names `review.md`, the file stays as it was, and the setup step that runs the command stops with it.
The default rules file `00-my-rules.md` is treated the same way.
To take the default of the installed version in place of your own text, move your `review.md` away and run `ham rules init` again.
The file may start with frontmatter that has one key:

```text
---
guard_minutes: 30
---
```

`guard_minutes` is the least time, from 1 to 480 minutes, that a run must have left for the round to start.
The default file leaves the key out, and the stage's own 20 minutes apply.
Any other key is refused, and so is a body that is empty. The body has no size limit of its own.
`ham` sends the body as you wrote it; the harness checks it again.

The round runs once.
It does not run in these cases, and the record says which:

- you set `run.review_round` to `off`,
- the harness ended the run (for example, the goal loop's stall brake),
- the last turn answered a message of yours that ended the goal loop (see “Messages to a working Cline”); the record's reason is `stop_message`,
- the last turn did not end with a message from Cline,
- the message has a line that starts with `BLOCKED:`,
- the last line of the message ends with a question mark,
- the harness could not count the changed files, or counted none,
- less than the guard time of the run's time is left.

The turn that follows is accepted like any turn.
If it fails (a provider error, a dead or silent engine, the deadline, no message) and changed no file, or the harness could not tell whether it did, the run keeps the outcome of the turn before the round.
If it fails after it changed files, the run ends with the round's own outcome, such as “Cline stopped: it ended its turn without a message”, never “Cline reported done”: `EVIDENCE.md` says that Cline's message before the round does not describe the delivered head, and the pull request description shows that label and quotes the report under "Cline's message before the review round".
If you cancel during the round, the run ends as your stop.
The label “Cline reported done” still needs a message and a changed file at the end.
`summary.json` and `EVIDENCE.md` record whether the round ran or why not, the commit before and after, whether it changed a file, and its seconds and tokens.
When the round changed files, the harness compares the head the round began at with the delivered head, after its own last commit.
`summary.json` (`deliveredChangedPathCount` and `deliveredChangedPaths`) and `EVIDENCE.md` then say how many paths outside `.ham/` differ, and name the first twelve.
The pull request says the same in the line below the label and the run line:

Checks that Cline ran in its work turn ran on that earlier head.
The harness says so in one more sentence in three places (the count stands in the sentence before it): in `EVIDENCE.md` after the paths, in the pull request header as the paragraph right after the line above, and on the run screen as a review-round notice once the harness has compared the heads at the end of the session:

```text
Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at. A VERIFY table for the final commit, if the round gave one, is in the round's last message.
```

The round's last message, quoted below the header, says what it ran after its change; the default prompt asks for a new VERIFY table of the final commit only when the review changed a file outside `.ham/`.
The count holds files that Cline left uncommitted in its work turn too, so the harness does not say that the message holds the goal checks: read the message, and when it has no VERIFY table for the final commit, the round reports no goal checks for the delivered head.
When the round failed or you cancelled it, the round left no last message of its own, and the sentence ends after its first part.
When no path outside `.ham/` differs from the head the round began at, neither the line nor the sentence appears.
Files that Cline left uncommitted count too: they are not in the head the round began at.
When it made such a commit, the line ends with `The delivered head includes the harness's commit, at the end of the session, of what the tree still held uncommitted.`
The line does not say which turn left those files, or which of the paths that commit holds.
The harness makes no judgment of the result.

Switch the round off for every run with:

```bash
ham config set run.review_round off
```

A stage can also switch the round off for all runs, and a run cannot switch it back on.
## Choosing a model

There are eight models.
All use the Bedrock Converse API in the Region of the stage. The list shows them with `us-east-1`.
Bedrock is the only provider.

These are the models of Cline, the default engine. Each engine has its own smoke records, so the models you can choose depend on the engine. The same model can be listed for both engines. The service refuses an engine and model pair without a record and names the pair.

| Alias | Name | Bedrock id | Context tokens | Max output tokens |
|---|---|---|---|---|
| `opus` | Claude Opus 5.5 | `us.anthropic.claude-opus-5-5` | 1,000,000 | 128,000 |
| `sonnet` | Claude Sonnet 5.5 | `global.anthropic.claude-sonnet-5-5` | 1,000,000 | 128,000 |
| `sol-6.1` | GPT-6.1 Sol | `us.openai.gpt-6.1-sol` | 920,000 | 131,072 |
| `astra-6` | GPT-6 Astra | `us.openai.gpt-6-astra` | 920,000 | 128,000 |
| `glm` | GLM 5.3 | `us.zai.glm-5.3` | 1,048,576 | 128,000 |
| `fable` | Claude Fable 5.2 | `global.anthropic.claude-fable-5-2` | 1,000,000 | 128,000 |
| `sol` | GPT-6.2 Sol | `us.openai.gpt-6.2-sol` | 920,000 | 128,000 |
| `astra` | GPT-6.2 Astra | `us.openai.gpt-6.2-astra` | 920,000 | 128,000 |

Claude Fable 5.2 needs provider data sharing. See "Models that need provider data sharing" below.

Claude Sonnet 5.5 is the built-in default.
Each listed model has a passing smoke record.
A model without one appears as "pending" and is refused.

The list is compiled into `ham` and the service.
The service refuses ids outside the list.
Refusals use HTTP 422 with `unknown-model` or `model-not-smoked`.

The catalog shows the context window and maximum output for each selectable model. Cline uses the smallest context window of the run's routes by default, so a
switch can keep the conversation within the new route's limit. Set `context.window_tokens` in the engine file or use **Context window** in Settings to lower it
for future runs. Discovery does not make the model selectable. It still needs a passing smoke record for the engine.

Aliases are lower-case in the list.
Typed aliases match while ignoring letter case.
Full ids must match exactly.

### Models that need provider data sharing

Some models run only in an AWS account whose Bedrock data retention mode lets them run, and only for a run that agrees to share its data with the model's provider. `ham` keeps `provider_data_share` and `aws_review` as they are and switches only `default` or `inherit`, to `provider_data_share`.
Claude Fable 5.2 (`fable`) is one.
`ham models` marks such a model with "needs provider data sharing", and prints a short paragraph about the setting under the table.

With the setting on, the prompts and answers of a run on that model go to the model's provider.
The provider may keep them up to 30 days for safety monitoring.
The setting is off by default.

Turn it on for every run:

```bash
ham config set run.provider_sharing on
```

Or turn it on in the Settings screen, or for one run with `--provider-sharing on` on the start command or in the Options box of the New run screen.
The flag wins over the file.
`--provider-sharing off` refuses sharing for one run whatever the file says.

While the setting is off, `ham` refuses such a model on the command line before it sends anything.
The message names the model, the reason and the three ways to turn the setting on:

```text
Claude Fable 5.2 (global.anthropic.claude-fable-5-2) needs provider data sharing, and the setting is off. With it on, the prompts and answers of a run on this model go to the model's provider, which may keep them up to 30 days for safety monitoring. Turn it on with `ham config set run.provider_sharing on`, in the Settings screen, or with `--provider-sharing on` for one run. Nothing was sent.
```

The service refuses a start request for such a model that does not carry `providerSharing: true`.
The reply is HTTP 400 with the code `provider-sharing-required`.
A run that did not agree never switches to such a model when its own model fails.

In the terminal app, a run on such a model with the setting off asks first.
When you submit, `ham` reads the account and its mode, and the New run screen shows a question in place of the model list.
The question names the model, what sharing means, the AWS account and the Region, and what `ham` changes there.
`y` agrees for this run only and starts it; the file is not changed.
`y` agrees to what the question shows, and to nothing else.
A `y` that is the first key of pasted text agrees to nothing: the question stays, unless the text also holds an `n` or an Esc, which decline it.
`ham` reads the account again before it changes anything.
When the account is no longer as the question showed it, `ham` changes nothing and starts nothing.
It asks again and shows what it now reads: another mode, another account or Region, a read that now fails, or one that now answers.
`n` or Esc starts nothing and says so: `Not started: you did not agree to provider data sharing for ... Nothing was sent and the AWS account was not changed.`
A choice in the file or on the command line is your agreement, so with `run.provider_sharing` on, or `--provider-sharing on`, `ham` asks nothing.
`--provider-sharing off` in the Options box refuses as on the command line.

The setting is half of the agreement.
The other half is the AWS account's.
The account's Bedrock data retention mode in the stage's Region must let the model run.
`ham` keeps a mode of `provider_data_share` or `aws_review` as it is.
In a mode that does not let the model run Bedrock refuses the call with a `ValidationException` whose text ends:

```text
data retention mode 'default' is not available for this model
```

When a run agrees, `ham` checks the mode right before it starts the run, with your own credentials, in the stage's Region:

- `provider_data_share` and `aws_review` are kept, and nothing is said, when your credentials belong to the stage's account.
- `default` and `inherit` are switched to `provider_data_share` and read back, only when your credentials belong to the stage's account. One line says so, on the terminal or on the run screen. It names the account, the Region, the old and the new mode, and the command that sets the mode back. The run screen also keeps the whole line in the run's `provider data sharing` card while `ham` stays open. On the Runs screen, the line of a resume or a retry shows whole in the panel above the note line. The switch covers every Bedrock call of the account in that Region and stays after the run: `ham` never sets it back, because other runs may rely on it.
- A switch that is denied (your credentials need `bedrock:PutAccountDataRetention`), that Bedrock refuses, or after which the mode does not read back as one that lets the model run stops the start. One message says why; no run starts and no model is called.
- `ham` changes nothing when the read of the mode is denied (your credentials need `bedrock:GetAccountDataRetention`) or fails, when the mode is one it does not know, when it cannot tell which account your credentials belong to, or when they belong to another account than the stage. The run then starts as before, with one line that says why, and Bedrock refuses the model if the mode does not let it run.

With several backends, the account is the one of the backend the run starts on.
For a new run that is the backend you chose, or `default_backend`.
For a follow-up, a resume and a retry it is the backend that holds the run they continue.
For a held start (`--after <runId>`) it is the backend that holds the run it waits for.
`ham` reads and switches no other account.
A start with no backend chosen is refused before any account is read.

A resume and a retry start the request the run was started with, so `ham` asks no question for them.
It reads the run's model from the run's row in the list of runs.
For a model that needs provider data sharing it then reads the mode as above.
With `run.provider_sharing` on it switches `default` or `inherit` and says so in one line.
With the setting off it switches nothing and starts nothing.
One message names the account, the Region and the mode, and the two ways on: turn the setting on, or have the account owner set the mode.

`ham` writes no file for the switch. The line on the screen is your record, and the account records the call to `PutAccountDataRetention` under your identity.

The account owner can also set the mode, for the whole account in that Region:

```bash
aws bedrock put-account-data-retention --region us-east-1 --mode provider_data_share
```

`ham doctor` reads the mode with your own credentials and prints one `provider-data-sharing` line; it never changes the mode.
The line says whether the setting is on and which mode the account has.
It is a `WARN` when the setting is on and the mode does not let such a model run; it says that `ham` switches it when such a run starts, and it names the command above with the Region of the stage.
It says `unknown` when your credentials may not read the mode (they need `bedrock:GetAccountDataRetention`) or Bedrock does not answer.
The line never makes `ham doctor` fail.

### How the choice is made

The first set value wins, in this order:

1. `--model <id|alias>` on the start command.
2. `HAMH_MODEL`, the model environment variable.
3. `default_model`, the config model setting.
4. The stage's default model for the run's engine, when the person who runs the stage set one: `./setup.sh --update --default-model <id|alias>` for a run on Cline, `./setup.sh --update --opencode-default-model <id|alias>` for a run on OpenCode.
5. The built-in default, Claude Sonnet 5.5.

`ham` asks the stage (`GET /v1/direct/models`) only when none of the first three is set or when you name no engine: one request reads the stage's default models and its default engine.
Each engine's stage default decides only a run on that engine (`--engine`, `default_engine` or the stage's default engine): a run on OpenCode never takes the stage's Cline default, and a run on Cline never takes its OpenCode default.
The stage serves its OpenCode default as the OpenCode row marked default in the list; a stage that set none marks OpenCode's own default.
`ham models --server` selects with the same rule.
`ham models --server` shows the stage's default model in its `default` field, and the stage's default engine in its `defaultEngine` field and in a line under the table.
When the stage's default model is one this `ham` does not list, a start from the command line stops and names `ham update`.
The composer of the terminal app says so and opens on the built-in default.
When the stage's list cannot be read, the start uses the built-in default.
A `ham` older than this setting keeps its own built-in default: its `ham models --server` shows the stage's default in `default` and notes that the lists differ.
A `ham` older than the OpenCode setting keeps OpenCode's own default for a run on OpenCode.
A follow-up from the terminal app takes the stage's default model that the app read when it started, with the same rule.
It reads no list for it, so a follow-up sends one request.
With several backends, the New run form reads the models and the default model of the backend its Backend box picks, once for each backend, and marks a model that backend's list lacks or whose quota is 0 in its account ("Several backends"). With one backend, the app reads the stage's default model once, when it starts.
A blank value counts as unset.
A wrong set value causes an error.
The error names its source.
It never falls through to the next layer.

The printed source labels are:

- `--model`
- `HAMH_MODEL`
- `config default_model`
- `stage default`
- `built-in default`

The start prints its chosen model on stderr:

```text
model: <name> (<id>), from <source>
```

### Model commands

Show the models without a network connection:

```bash
ham models
```

A `*` marks the model the next run would use.
The `default` label marks the built-in default.
The output also shows:

```text
next run (<source>)
```

A model without a passing smoke record gets this text:

```text
pending: no passing smoke record, not selectable
```

Under the table, a `Notes:` heading lists one line for each model that has a note.
`ham models` lists 8 models, and the notes it prints are these:

- `sol-6.1`, GPT-6.1 Sol: an earlier Sol model. The name `sol` selects GPT-6.2 Sol, and `sol-6.1` selects this model.
- `astra-6`, GPT-6 Astra: an earlier Astra model. The name `astra` selects GPT-6.2 Astra, and `astra-6` selects this model.
- `glm`, GLM 5.3: it reasons at high effort by default. A long reasoning turn can take many minutes at high, and at xhigh it can end without an answer. Set `reasoning.effort` to `low` for quick work. GLM 5.3 is not recommended for a first run.

JSON output adds `selected`:

```bash
ham models --json
```

Read the stage's list:

```bash
ham models --server
```

The stage serves it from `GET /v1/direct/models`.
It differs from the list of `ham models` in these ways:

- `ham models` lists the models of Cline, the default engine, from this build. `ham models --server` lists the rows of every engine the stage runs, the Cline rows first and then the OpenCode rows.
- A model that both engines run has one row for each engine, with that engine's own context window. GLM 5.3 has a Cline row only.
- The table of `ham models --server` starts with an engine column that names the engine of each row, and each line under `Notes:` names the engine of its row.
- The `*` and `next run` stand on one row: the row of the engine that a run naming no engine uses (`default_engine`, else the stage's default engine, else Cline).
- `ham models --server --json` names the engine in each row's `engine` field; a row without the field is a Cline row.
- The stage reads the tokens-per-minute quota of each model in its own AWS account (Service Quotas, service Amazon Bedrock) when it answers. A model whose quota is 0 cannot run on that stage: its row says `cannot run on this stage: tokens-per-minute quota <code> is 0 in account <account> (<Region>)`, and a block under the table names each such model with its code and account, and each model whose quota the stage could not read, with the reason. `ham models --server --json` carries the read in each row's `tpmQuota` field (`code`, `account`, `region`, `state` `zero`, `available` or `unread`, `value`, `reason`). The account owner can raise a quota in Service Quotas; the next read sees the new value.
- `ham models` reads no stage, so it shows no quota.
- `ham models --server` adds a `Routes` block under the table: one row for each row of the stage's list, in the stage's order, from which the harness builds each run's failover list ("Step 2: switch" under "When the model provider fails" gives that list's order). Each row names the engine, the route id, its Region, its profile kind (`us. profile`; `global. profile, may serve from any Region`; `Mantle route`; `in-Region model id`) and `smoke record` or `no smoke record`. `--json` carries the same rows as `routes` (`engine`, `id`, `region`, `profile`, `smokeRecord`). The stage's list holds each model's own route only, so the other profile of a model, which a run may switch to, is not in the block; the block says so in its last line, which `--json` carries as `routesGap`. `ham models` (without `--server`) has no block.

It notes when the stage's default differs from this build's.
It also notes when the stage's short name of a model differs from this build's.
`--model`, `HAMH_MODEL` and `default_model` take this build's names, the ones `ham models` lists.
A full id means the same model on both.

Set the config choice:

```bash
ham config set default_model <id|alias>
```

This stores the full id.
It refuses unknown models and models without a passing smoke record.
It lists the available choices.

Read or remove the config choice:

```bash
ham config get default_model
ham config unset default_model
```

### Model errors

An unknown model from `--model` produces this error:

```text
unknown model "gpt-9" (from --model); choose one of: <list>
```

An error from `HAMH_MODEL` adds:

```text
; unset HAMH_MODEL, or set it to one of these
```

An error from the config adds:

```text
; fix it with ham config set default_model <alias>, or remove it with ham config unset default_model
```

A model without a passing smoke record produces:

```text
model "<input>" (from <source>) is listed as <id> but has no passing smoke record, so it is not selectable yet
```

### GLM 5.3

GLM 5.3 cannot switch reasoning off.
With `off`, Cline sends GLM 5.3 low effort.
A default run uses high effort.
That level comes from the model's row in `engine/catalog/models.json`.
Fork patch `0012` sends the level as `reasoning_effort` and sends low when no level is requested.

A long reasoning turn of GLM 5.3 can take many minutes at high.
At xhigh, it can end without an answer.
You can request xhigh with the engine setting `reasoning.effort = "xhigh"`.
High remains the default.

Set the level in the engine file `engines/cline.toml`.
You cannot set the level per run from `ham`.

GLM 5.3 stays selectable.
It is not recommended for a first run.

### When the model provider fails

Amazon Bedrock can time out, throttle or fail. The harness handles these errors, and you do nothing. The work already done stays in the work tree.

**Step 1: resume.** The harness resumes the same Cline session with one fixed sentence:

> A previous attempt on this work tree was interrupted by a provider failure. Inspect the work tree and continue the task.

It tries up to 3 times on the model you chose. An error that will not pass by itself gets 1 try. After the engine's own idle timeout (Cline ends a model request that sends no stream event for the stage's silence limit less two minutes, 780,000 ms by default) it tries once more, then moves to the next route; `run.idle_timeout_retries` sets that count (0 to 6, default 1, never more than the 3; with 0 the run moves to the next route at the first idle timeout), and a run with only one route keeps the 3. Each try follows a pause. `summary.json` lists every try under `attempts`.

**Step 2: switch.** If your model keeps failing, the harness moves the same Cline session to the next route. A route is one model id at Bedrock. The order is:

1. The other inference profile of your model (`us.` or `global.`).
2. The other models of the same vendor.
3. The remaining models.

At most 8 routes follow the model you chose. Every route has a passing smoke record and runs in `us-east-1`. Cline keeps the conversation. A tool result from the first model reaches the second. A new model starts with the next prompt, so a switch always follows a failure.

**A Region-bound vendor stays in its Region.** Some providers bind a model's encrypted reasoning to the Region that wrote it, so a conversation moved to a route that serves from another Region can break. For a vendor on the harness's list of such vendors, a run never moves its session to a route in another Region or to a `global.` profile, which may serve from any Region: each time the harness picks the next route it leaves those routes out for the rest of that prompt's failover and goes on to the next route in the same Region; a later prompt leaves them out again while the session is still on that vendor's route. The switch record says which routes it left out and why, and so does a wait while every route the rule left is down. When the rule leaves no route to switch to, the run stops switching and says so in a notice that names the routes it left out ("No route that keeps the session in its Region was left ..."). A new session may start on any route. Today OpenAI is the one vendor on the list: an earlier measurement outside this product saw a mid-conversation switch of a GPT model's route between Regions fail with the provider's error, so a run on a GPT model never moves its session to the model's `global.` profile or to another Region, and moves only to a route in the same Region that is no `global.` profile (for example from GPT-6.1 Sol to GPT-6.2 Sol, both `us.` in `us-east-1`, or to the `us.` route of another vendor's model there). Every other vendor, Anthropic's `us.` and `global.` profiles included, switches as described above. The harness takes a `us.` profile as one Region and counts a `global.` profile as crossing Regions; a measurement of each kind of switch changes the list.

A fallback route gets 1 resume after an error that passes by itself and none after any other error. A route that Bedrock refuses (model not found, access denied) is dropped for the rest of the run.

When the model provider's content filter blocks a response (Cline's error says "the response was blocked by a content filter"; OpenCode ends its answer with the stop reason `refusal` and sends none of the provider's text, which the harness reads as the same block), another try on the same model does not help. The run moves to the next model of the same vendor in the list above: Claude Opus 5.5 moves to Claude Sonnet 5.5. It skips the blocked model's other profile. The blocked model stays out for the rest of that session: a later prompt, such as the review round or your answer to a question, does not go back to it, and a question does not offer it. A new session may use it again. When no other model of that vendor is left, the run takes one more step: it moves to the similar model of another vendor that the model list names and goes on. For Claude Opus 5.5 and Claude Sonnet 5.5 that is GPT-6.2 Sol, on both engines: if Claude Opus 5.5 and then Claude Sonnet 5.5 were blocked, the next prompt goes to GPT-6.2 Sol on its `us.` route (its `global.` route is next if Bedrock refuses the first). The step to another vendor's model also follows when, after the block, the move to a model of the same vendor was refused or did not answer and no other model of that vendor is left. The step is a switch of the kind `model` and the class `content_filter`, in the `provider-switch` event and in the summary's list of switches, and its detail says that the content filter blocked the response, that no model of the first vendor was left, and that the run moved to another vendor's model. After the step the same rule applies to the new vendor: a block on GPT-6.2 Sol moves the session to the next OpenAI model of the route list, then to the next vendor of the model list if it names one, and otherwise the run stops; it never goes back to a blocked model. The rule of a Region-bound vendor above holds on the new vendor too, so a block on the `global.` route of GPT-6.2 Sol stops there. The routes whose switch with the new model was not measured (today GLM 5.3 against GPT-6.2 Sol) are left out for the rest of the session. A Claude Fable 5.2 run and a GPT run get no such step: they end as before after the models of their own vendor. `run.content_filter_other_vendor = false` switches the step off, and the run then ends on the provider after the last model of its vendor, as it did before the step; `run.content_filter_switch = false` ends the run at the first block, so it turns both moves off. The model list holds the chain as data (the `contentFilterNext` name of a row of `engine/catalog/models.json`), so a model of a third vendor joins it with its own rows and a name, and no new code. When no move can be made (no other vendor's model is named, or each one is refused or does not answer), nothing more goes to the blocked model. A later prompt, such as your answer to a question, first asks for the move again, and it is not sent when the move still cannot be made. The run then stops on the provider as it did at the block: when the run has an answer window, it asks you, and you can choose another model it offers, start a new session or finish; otherwise it ends with "Cline stopped: the model provider failed". `run.content_filter_switch = false` switches the moves off: the run then ends on the provider at the first block.

**A block at a high reasoning effort.** When the run reasons at `xhigh` or `max` and the content filter blocks a response, the run first tries the same model once more at `high`, the default level, and only a block after that moves it to the next model of the vendor. The maintainers report runs on Bedrock in which Claude Sonnet 5.5 and Claude Opus 5.5 were blocked at `xhigh` and answered the same prompt at `high`. The try is a switch of its own kind, `effort`, in the summary's list of switches, and the Detail line of the run card says "Lowered the reasoning effort to high after a content filter block." after the `Ran on` sentence. The try needs an engine that can change its level during a session: an engine that offers its level as a session option (an option of the category `thought_level`) gets it; the pinned Cline (3.0.71 with the patches of `engine/cline/`) offers that option when it started with a reasoning level, and a session that offers none gets the move to the next model at once. A run at `high` or lower gets no such try. To switch the try off, set `run.content_filter_lower_effort = false` (`ham config set run.content_filter_lower_effort off`); the run then moves at once as `run.content_filter_switch` says.

**Back to your model.** When the route in use fails, the harness first tries the model you chose once more. It does this only if that model last failed at least 2 minutes (120 seconds) earlier. A run that finishes on a fallback route stays there.

**When every route is down,** the run waits instead of failing. The first wait is 30 seconds. Each later wait is half as long again, up to 5 minutes. After each wait, the harness sends a tiny test request to the usable routes in order and starts again on the first route that answers.
The waiting keeps the silence watchdog quiet.
It ends when a route answers, when you run `ham cancel`, or at the run's time limit. At the time limit, the label is "Cline stopped: the run reached its time limit" and the detail says "Every route was down for the last N s."

If Bedrock refuses every route, no wait can help. The run ends with "Cline stopped: the model provider failed" and delivers what exists.

A run the model provider stopped is not finished work, and nothing calls it complete. Its status is `stalled` with the reason "the model provider stopped the run before Cline finished" ("(its content filter blocked a response)" follows for a block), and `ham watch` exits with 16. The Detail line of its card shows the provider's text; for OpenCode, which sends none, it says in the harness's words that OpenCode ended its answer with the stop reason `refusal`. The `ham runs` line of such a run ends with `provider detail: ` and the provider's text, `ham runs --json` carries the text as `providerDetail`, and the note under the Runs table shows it for the selected run; they show at most the first 1,000 characters of the text, the limit of a run's detail, and a cut adds no `…`. Its pull request's title begins `ham: [provider error]`, and the description says that the pull request keeps the work so far, quotes the provider's text and names `ham continue <runId>`; `--model` picks another model. The saved copies stay as for every run.

**What you see**

- The Detail line of the card begins "Ran on <model> after <n> switches." (for example "Ran on us.zai.glm-5.3 after 9 switches."; one switch reads "1 switch"). It shows the raw Bedrock id.
- The status line, the first row of the run screen, names the model the run is on now, so after a switch it shows the new model. The Model line of the status block keeps the name of the model you chose, and while the run goes on its Route line shows the model in use and the switch count, and a Region line under it names the Region and profile kind of that route (`Region us-east-1 (us. profile)`), as this `ham`'s model list holds them; a route the list does not hold reads `not in this ham's model list`. Before any switch, after a new session and once the run is over, neither line is shown.
- `ham models --server` lists the routes of every model with their Region in its `Routes` block, described with the other differences of `ham models --server` above.
- `EVIDENCE.md` in the zip has a "Ran on" row only when the run switched. `evidence/direct.json` holds `finalModelId` and `modelSwitches`. `summary.json` lists every switch under `switches`.
- The run can take longer, and the code in the zip can come from more than one model.

**Limits**

- Cline's own stop is not a provider failure. Its loop guard stops after 5 identical tool calls in a row. Its mistake limit stops after 6 failed tool calls in a row. The harness resumes the same session once on the same model. It never switches the model for this stop. After the resume, the harness asks you what to do. Cline waits for a long background job with one bounded wait that it sends again while the job runs. Its loop guard does not count a wait that is sent again: an identical call that follows one that took at least 50 seconds, with the default command time limit. Cline leaves such repeats out for up to two hours in one row of identical calls. After that, it counts them again from where the count stood. A repeat of a call that returned sooner counts as before. After those two hours the loop guard can still stop on such a wait. A stop of the loop guard is not counted as that one resume when Cline was waiting for a long background job with one bounded wait that it sent again, and each of those waits lasted at least 50 seconds. With a short command time limit that number is half of the session's wait bound, and it is never less than 5 seconds. The wait bound is nine tenths of the command time limit, and at most 240 seconds. The harness passes over at most three such stops in one session of a run. The 50 seconds, the 5 seconds, the three stops and the two hours are fixed, so that a session that only waits still comes to an end, and no setting changes them. The wait that the lifecycle pack names takes the session's bound, and a rules file that you kept from an earlier release names `timeout 100`: a stop on either wait is not counted. See the chapter “When Cline gets stuck”.
- Before sending the whole conversation to another route, the harness sends that route a small test request. The bound is 12 provider-failed prompts in a row with no completed tool call. At that bound, it stops sending the conversation. It tests only the route you chose. After 30 minutes with every route down, it raises one notice. It keeps waiting.
- The card shows the raw model id and never a display name, and its status box keeps the model you chose.
- One output limit and one context window apply to the whole run. Each is at most the smallest of all routes; a Cline context-window setting can lower the window further.
- Only `us-east-1` routes are used. The harness does not cycle Regions. A vendor whose encrypted reasoning is Region-bound never has its session moved to another Region or to a `global.` profile (OpenAI today; see "A Region-bound vendor stays in its Region" above).

```bash
ham models
ham config set default_model sol
HAMH_MODEL=opus ham "..." --s3-only --direct
ham "..." --s3-only --direct --model astra
```


### When the session disk is full

A run has two disks. The root volume holds the tools, `/tmp` and the engine's own files. The checkout sits on session storage that holds 1 GiB, and that limit cannot be raised. Neither the model nor the harness can read how much of that 1 GiB is used, because the mount always reports 0 used.

Cline's Rust builds can fill it: one `cargo test --workspace --no-run` of a large repository wrote 965 MB of build output into the checkout. The build output of Cargo goes to a folder on the root volume, outside the checkout. The setting `AGENTD_CARGO_TARGET_DIR` can name another absolute folder, or the word `checkout` to keep Cargo's own `target/` folder in the repository.

Before the disk is full, the harness prunes old Cargo build output while a prompt runs. Every 60 seconds (`AGENTD_DISK_CHECK_S`) it reads the free space of the root volume. Below 1536 MiB (`AGENTD_DISK_PRUNE_MB`) it prunes the Cargo target folder of the run. A unit (a crate or a test binary) that Cargo compiled in the last 20 minutes (`AGENTD_CARGO_KEEP_MIN`) is never removed. Cargo records when it compiled a unit and leaves that record alone when a later build finds the unit fresh, so a dependency that every build needs also looks old. The harness therefore removes first the older copy of a unit that has a newer copy, which another set of features makes. Only when the root volume is still below the stop mark of 512 MiB (`AGENTD_DISK_LOW_MB`) does it remove the other old units too, and the next build compiles those again. It prunes a profile directory such as `debug` only while no Cargo build runs there: it takes Cargo's lock files without waiting, skips the directory when a build holds them, and keeps the locks while it removes, so a Cargo that starts meanwhile waits a moment. It prunes nothing while a program runs from the target folder, such as a test binary of a test run in progress. It never follows a link and never touches anything outside the target folder. Each prune that removes something writes one notice with the number of units, an estimate of the space freed and the free space after it. A value of 0 for `AGENTD_DISK_CHECK_S`, `AGENTD_DISK_PRUNE_MB` or `AGENTD_CARGO_KEEP_MIN` switches the pruning off. A run that still runs out of disk ends as described next.

When a model request fails with error -32603, the harness measures the disks before it treats the error as the provider's fault. It adds up the files in the checkout and reads the free space of the root volume. The disk counts as full when the checkout holds 960 MiB or more (`AGENTD_WORKSPACE_LIMIT_MB`), or when the root volume has less than 512 MiB free (`AGENTD_DISK_LOW_MB`). A value of 0 switches that check off.

The engine's own error text counts too. The session storage turns read-only once it is full, so the error can read “Read-only file system (os error 30)” instead of “No space left on device (os error 28)”. Either text stops the harness at once, even when the numbers show room, and the harness still reads the numbers and puts them in the words. A read-only text names both causes: “the session disk is read-only or full”. A text that says no space while both numbers show room is not called a full disk; see “When the session's storage refuses writes”.

If the disk is full, the harness stops at once. It sends no more prompts and tries no other route or model, because they would meet the same disk. The label reads “Cline stopped: the harness ended the run (…)”, and the brackets hold the cause with its numbers, for example “the session disk is full, workspace 975 MiB against a stop mark of 960 MiB, root 2400 MiB free”. With the same error and enough room, nothing changes: the harness resumes the work and switches routes as before.

When both numbers show room and the engine's error says no space left on device, or ham's own test write to the session's storage is refused, the stop is the same and its words say what was seen. The brackets then read “the engine reported no space left on device, but the files add up to 158 MiB of 1024 MiB, root 5343 MiB free”, or “the session's storage refused a write while its files add up to 158 MiB of 1024 MiB, root 5343 MiB free”. The question offers a message with `ham say` to go on once the storage takes writes again, or `ham finish`.

The copies of the work and the engine's temp folder (`TMPDIR`) are on the root volume. When a tool's output names no space left on device, or a copy of the work fails for want of room, the harness also reads the free space of the root volume and makes a small test write there. The run goes on, and nothing waits for it. A refused write brings one notice until the root volume takes a write again: “The disk that holds the session's temp folder and the copies of the work refused a test write: no space left on device, 0 MiB free. Copies of the work can fail until it has room again. Nothing is deleted.” A root volume with less than 512 MiB free (`AGENTD_DISK_LOW_MB`) brings the early warning “The session's root volume is running low”, once until it has room again.

**What you can do.** When the run has an answer window, it asks you right away. The question offers two answers: a message with `ham say`, for example asking the engine to delete build output or temporary files, or `ham finish`. The question names the engine of your run, Cline or OpenCode. That engine may not be able to answer while the disk is full. If your message fails the same way, the run asks again, up to the usual three questions. The work already saved is delivered when the run ends. When the root volume has no room (no free space at all, or a refused test write while it is below its low mark), the run asks nothing and ends at once with what exists, because the engine keeps its conversation there and no message could reach it (issue 1375). Its notice names the engine and says that `ham continue` goes on from that work in a new session on a fresh disk.

**Early notice.** Before a prompt, the harness reads the same two numbers. When the root volume drops below its low mark, or the checkout reaches 90 percent of its stop mark, the run shows one notice such as “The workspace folder is nearly full: 900 MiB used against a stop mark of 960 MiB”. A new notice comes only after the number has gone back across the mark. The harness deletes nothing. `ham watch` prints this notice in the worker's own sentence. The `--json` view of `ham watch` carries it in `diskNotices`.

### When the session's storage refuses writes

The session's storage can refuse writes while its files do not fill its 1 GiB. A program then gets “No space left on device”. The storage reports no use, and nothing a session can measure shows a cause. The storage service's own log says it, once for each refused write: “Write failed: waiting to be backed up.” A session cannot read that log, so ham says what the refusal has meant on this storage and not why this one came.

What was measured: refusals were seen in sessions that kept or rewrote about 300 MiB or more in large files. The files came from commands of the run, with git or with a plain script, or from ham restoring the repository at the session's start. So far, no refusal was seen in sessions that kept or rewrote about 160 MiB or less in large files. In later measurements, refusals were seen in sessions that had kept a little more than that, between 160 and 161 MiB in two large files, and had rewritten 321 to 805 MiB of git pack files. The size in a notice is what the session's files add up to when ham measures them: files that were written and replaced before are not in it. The notices of those sessions gave 161 to 166 MiB so far. The refusals that cut the work short gave 161 to 165 MiB, and the one refusal that came after all the work was written gave 166 MiB. After restores on the session's storage, refusals were seen seldom with a repository of 300 MiB, more often with 600 MiB and after every measured restore with 920 MiB. Those repositories held random bytes in files of 10 MiB. After the largest restore, refusals kept coming for the 30 minutes that were measured. The refusals that the measurement saw lasted from under 2 seconds to 89 seconds, and each ended by itself. What brings a refusal about is not known, so this page promises no way to avoid one.

**Before the work.** On the microVM, the harness reads the workspace folder at the start of a session. If the reading is more than 200 MiB, the run says two lines before the engine's first prompt: “The workspace folder holds 920 MiB. In measurements this storage at times refused writes from 300 MiB up and none up to 200 MiB. The run goes on.” and “A new run with --compute instances, where the stage has such machines, keeps the workspace folder on the machine's own disk. That machine runs no containers.” The size is the session's own reading: the space the files take, in whole MiB. A reading that was cut short reads “holds at least … MiB”. Nothing is refused, stopped or deleted. In the measurements on the session's storage, 200 MiB was the largest restored repository size with no refused write, and 300 MiB was the smallest restored repository size with a refused write. Both numbers are fixed in ham and change only with new measurements. Each of the two sizes comes from one measurement only: 300 MiB from the first one, which also restored 600 and 920 MiB, and 200 MiB from a later one, which also restored 60 and 100 MiB. The later one did not restore 300 MiB again. With repositories of 60, 100 and 200 MiB no refused write was seen. With the 920 MiB repository refusals came again, the first of them 30 to 67 seconds after the engine started. A repository of about 600 MiB in 15,360 files of 20 KiB, whose history was one pack file of 301 MiB, met refusals too. Restored sizes between 200 and 300 MiB and between 300 and 600 MiB were not measured, and neither were many small files without a large pack file. The two lines come once per session. A later session of the same run says them again, because it restores the work again. A folder that grows past 200 MiB during the work brings no such line. The reading stops after 500,000 entries or 5 seconds, and a reading cut short at or below 200 MiB brings no line. `ham watch` prints both lines, and the run screen shows them in the conversation. The card of a finished run shows neither line. The second line names `--compute instances`, which keeps the workspace folder on the machine's own disk where the stage has such machines. `ham continue <runId> --compute instances` starts such a run from the code a run delivered; `ham resume` keeps the compute of the run it resumes. In one measurement on one stage, a 920 MiB repository was restored on such a machine and no refused write was seen in the ten minutes that each session was watched. This page promises no way to avoid a refusal.

While it lasts, a command can create a file and cannot write its content. A file that a command wrote in that time can be left empty, also when it had content before, and with no error text. ham does not know which files. A later write to a file that a program was writing when the storage refused can be answered with “No space left on device” once more, after the storage takes writes again. This was seen with a file a script appended to: its first append after the refusal got the error and its row was in the file twice, the append after that worked, and ham's own test write worked, so no notice came; run the command again and look at that file.

To find files that a refusal left empty, compare two copies: `ham emptied <older copy> <newer copy>` lists the files that are empty in the newer copy and were not empty in the older one. The copy from before the refusal (`ham pull <runId> --before-refusal <notice id>`) and the newest copy (`ham pull <runId> --snapshot`) are the usual pair. A listed file can also be one the run emptied on purpose, and a file a command left empty that was empty before is not listed. See “List the files a newer copy has emptied”.

ham makes a small test write of its own when a tool result names no space left on device, and before each prompt. It also reads what comes of the small write it makes on that storage after each saved copy. The words of a tool result alone bring no notice, because a search or a test log can quote them. When ham's own write is refused and the files leave room, the run says so with the size of the files, for example “The session's storage refused a write while its files add up to 165 MiB of 1024 MiB (no space left on device).” The notice goes on with what is known: “On this storage a refused write with room left has meant that data the session wrote is still waiting to be backed up. In measurements each refusal ended by itself, the longest after about a minute and a half. With a large repository it came again.” It says so again, shortly and with a count, only after a write worked in between. ham does not stop the run, sends nothing to the engine and deletes nothing. When the files have reached 90 percent of the stop mark, the notices and the stop of “When the session disk is full” apply instead.

When a stretch of refused writes ends, the worker's log gives how many refused writes that stretch saw (`refused writes in the stretch:`; the stretch brought one notice for all of them, or none when the files were at the warning mark), the seconds from the last refused write to ham's next own write, within which the refusal ended and which is not the length of the refusal, and the seconds from the first refused write, an upper bound of the refusal from that write on. ham writes no small write while nothing asks for one, so the refusal can have ended long before either number.

ham does not see every refusal. One that begins and ends between two of ham's writes is not seen, a program that does not check its writes prints nothing, and only the last 256 KiB of a tool result are read. A refusal that no command and no write of ham met has harmed no file.

A refusal can begin and end inside one long command. The command then fails with “No space left on device”, and ham's own test write after the command's result works. When the call failed (an error, or an exit code other than 0) and its result names no space left on device, the run says once per session: “A command failed with no space left on device, and ham's own test write right after it worked. A file the command wrote can be empty.” This notice names no size and no copy, because ham cannot tell when that refusal began. A command that prints the words and ends well brings no notice. When ham saw no refused write of its own in the run, the card of the run that ended has `Storage` rows for this notice: when it came, that a file the command wrote can be empty, and `ham pull <runId> --snapshot` for the newest copy. Look for empty files in the work and run the command again.

At the end of a run ham writes two git settings files of the repository, `.git/config` and `.git/info/attributes`, back as the run found them, before it commits the work. That is a write of ham's own on the session's storage. ham writes each file beside itself, has the storage confirm the data and only then puts the file in place, so a refused write leaves the file as it was. While the storage refuses the write, ham first saves a copy of the work as it is and then writes again every 5 seconds for up to 270 seconds, three times the longest refusal that was measured. The 270 seconds start after that copy. The run then ends as it would have, later by the time the refusal lasted, and it says that the storage refused a write, as for any other write of ham's own. When the storage still refuses the write after 270 seconds, ham makes no commit in that checkout. When the engine had reported done, the run ends “Cline stopped: the harness ended the run (…)”. The brackets hold “the session's storage refused the write of .git/config for 270 s; agentd did not commit or bundle the checkout”. Its detail goes on: “Each try was answered with no space left on device. What the engine did is in the checkout and in the newest copy, if one was saved: ham pull <runId> --snapshot downloads it.” A run that ended another way keeps its label, and its error says that the storage refused the write and names the same command. When the storage does not answer a write at all, ham saves the copy of the work after 5 seconds and waits no longer than the same 270 seconds. A run the engine had reported done then ends “Cline stopped: the harness ended the run (…)”. The brackets hold “the session's storage did not answer the write of the git settings for 270 s; agentd did not commit or bundle the checkout”, and its detail names the same command. A label that ends “.git/config is not what the run started with” says something else: the file did not read as it did at the start of the run after ham had written it, so something changed it.

The notice names two commands. `ham pull <runId> --snapshot` downloads the newest copy, which holds the files as the work tree held them, empty ones included. `ham pull <runId> --before-refusal <notice id>` downloads the last copy saved before ham first saw the refusal in that session; the notice prints the command with its id (see “Pull the copy from before a storage refusal”). That copy can lack your latest changes, it is not checked for empty files, and it is kept for 30 days after a newer copy replaced it. When the session had saved no copy before, the notice says so and names the first command alone. A later session of a run is the exception. It started from work an earlier session saved: the last saved copy of the work, as after a lost session, or the work that session left at its end, of which it saved a copy first. When the session had saved no copy of its own before ham first saw a refusal, every notice of that session names the copy the session started from. Such a notice says first that the session had saved no copy, and then: “Copy <n> of session <k> (<time>) is the copy this session started from”, with the command `ham pull <runId> --before-refusal <notice id>` and the id of the session's first notice. That copy stays while the stage exists. If a newer copy of that earlier session replaces it, it is kept for 30 days after that. A later session that started from the files read back from a lost session's storage names no copy, and neither does one for which ham could not show that a saved copy holds the work it started from. After the run, the `Storage` rows of the card say how often ham saw a refusal, over every session of the run, and name both commands. A follow-up with `ham continue <runId>` starts on storage of its own.

### Prompt help

With `run.prompt_help` on, which is the default, Ctrl-S on the New run screen asks the utility model once for a clearer wording of your prompt before the run starts.
It asks whatever the length of the prompt.
Nothing is sent to the engine while the helper is asked.
The screen says `Asking the helper for a clearer prompt ...`, and Enter starts the run with your text at once.

When the helper has a suggestion, a panel shows the suggestion and your text below it.
Enter starts the run with your text.
`s` starts it with the suggestion.
Esc goes back to the form, with your text in it, and so does Ctrl-C.

A suggestion that has more rows than the panel scrolls.
The arrow keys move it a row, and PgUp and PgDn move it a page.
The lower edge of the panel names the lines on the screen and says `more below` while text stands below them.
`s` waits for the end of such a suggestion: it starts nothing before the last row has been on the screen, and until then the keys line reads `↑↓ PgUp PgDn scroll to the end, then s sends it`.
A window that is too short to give the panel a row shows nothing of the suggestion: until the suggestion's last row has been on the screen, the keys line reads `Make the window taller to read the suggestion` and offers no `s`, and Enter still starts the run with your text.
Your own text is cut and ends in `…` when it does not fit below the suggestion, and it is left out while the suggestion scrolls; Enter starts the run with all of it.
Pasted text cannot send the suggestion or start the run, from the panel or while the helper is asked: Enter and `s` start nothing in a burst of keys, the first key included, or right after a paste, which is how pasted text arrives on some terminals.
While the helper is asked or the panel shows, a press of the mouse on a box or a row changes nothing; the words of the keys line can be pressed.

A stage of this release in `us-east-1`, the Region where the helper runs, serves prompt help by default; the person who runs the stage can switch it off there.
A stage in `us-west-2` runs with the helper off, so the helper suggests nothing, names no run and tags none, and a run starts with your text as before.
When the helper has nothing to add, or the stage does not serve prompt help, the run starts with your text and nothing more is shown.
When the helper fails or is slow, the run starts with your text and one line on the run screen says that prompt help was not available.
A stage of an earlier release has no prompt help: the run starts with your text, and one line, shown once, names `ham update`.
A stage that answered that it serves no prompt help is not asked again until you start the terminal app anew.

The helper reads the prompt you typed and nothing else: no file, no repository and no earlier run.
It reads at most 2,000 characters: a longer prompt gets no suggestion, because a helper that read a part must not suggest a rewrite of the whole.
A prompt that holds something shaped like a credential is not sent to it.
The suggestion becomes the prompt of the run only when you choose it with `s`.

`ham config set run.prompt_help off`, or the row "Prompt help" of the Settings screen, switches prompt help off.
A command or a script (`ham "<prompt>"`, `ham continue`) never asks the helper, and neither does a follow-up, a message or an answer typed in the terminal app.

### When the session machine runs out of memory

A command of the engine can use up the session machine's memory. Without the guard, the machine stops answering. The session goes silent. The run loses what it writes after its newest saved copy. With the default settings, the worker reads how much memory the session machine has available every 100 ms. While 1024 MiB or more are available, it does nothing else. Below that floor, the guard looks for one command of the engine to end.

The guard counts each command together with everything it starts. It picks the command that holds the most memory. It ends that command and the processes below it only if they hold more memory together than the engine itself. It never ends the engine or the worker. Outside an engine command it ends only what an earlier command left behind, as the next paragraphs say. OpenCode runs its session in a server of its own, `opencode serve`, and runs every command below that server. The guard counts the server as part of the engine and never ends it, so the session goes on after an end.

Each end shows as one notice on the run screen and appears once in `ham watch`, each sentence on a line of its own. "The harness ended a command of Cline because the session machine was running out of memory, with 812 MiB left. The command starts with `bash -c cargo test --workspace`, held 3120 MiB and is end number 1 in this session. The guard changed no file of the work and the copies of the work go on. `ham pull <runId> --snapshot` downloads the latest copy." The JSON view of `ham watch` carries the notices as `memoryNotices`, each with its time (`at`) and its sentences once (`lines`). When memory hovers just under the floor, the notices at which nothing was ended for the same reason (the same holder of the memory and the same conclusion) become one entry: it adds how many came (`count`), the time of the last one (`lastAt`) and the lowest MiB left (`lowestMib`), and line mode adds one sentence with the same. The run view keeps the newest 32 entries; `memoryNoticesDropped` says how many older notices it dropped (a dropped entry counts for every notice it stood for), and line mode says once per watch that the view keeps only the newest notices. The engine sees its command end. The next prompt the harness writes tells the engine in one sentence that the harness ends the command for lack of memory and will end it again unless it needs less memory.

The run goes on. The engine may run the command again. The guard ends it again when memory runs low again. No count of ends stops a run. The guard changes no file of the work. The copies of the work go on. `ham pull <runId> --snapshot` downloads the latest copy.

**What it does not protect.** The guard cannot protect the run when the engine itself holds the memory. Work that the engine forks without starting a program is never ended, whatever memory it holds. A process that a command started and left behind when the command itself ended is handed to process 1 and stands outside the engine's commands (issue 1356). Below the floor the guard counts such processes of the engine's user and ends the largest group of them, with everything below it, only when it holds more memory than the engine, its largest command, the worker and the machine's shared memory, and only when each of its processes carries the marks by which the end of a session stops what the engine left (the run's own tag, the engine's own user, the sandbox's filter). Its notice names the program, the process id and the MiB, and the next prompt tells the engine in one sentence so that it can start the process again if the work still needs it. When files in memory-backed folders hold the most (shared memory, `Shmem`), ending a process frees none of it: the guard ends only a command that holds more than the engine, which frees that command's own memory, and its notice names each memory-backed folder that holds the engine's temporary folder, the work tree, `/tmp`, `/var/tmp` or `/dev/shm`, with its MiB. On the machine of the Instances runtime the engine's temporary folder and `/tmp` are on disk and `/dev/shm` is memory-backed. Every notice of a crossing also gives the machine's memory, the engine's, the largest command's, the worker's, the processes left to process 1, shared memory and process memory (`AnonPages`). It cannot protect the run from a process left behind that holds less than the engine, or one without those marks. It cannot protect the run from a container a command starts. It cannot protect the run from the test commands of the clean-checkout test report. When a container, a test command of the report, or a process a command left behind holds memory outside the engine's commands, the guard can still end the engine's largest command if it holds more memory than the engine. It cannot protect the run from a process that stays after the guard signals it. It cannot protect the run when memory fills faster than a read every 100 ms and one look at the processes can catch. A lower floor or a longer interval lets that happen at a slower fill. A measurement on a test stage ran a stand-in for the guard: a program that read the available memory every 100 ms, knew the one program it had to end and looked at no other process. With a floor of 1024 MiB, the stand-in ended that program in time at fills of 80 and 400 MiB a second and at the fastest fill the measurement could make. The guard itself is measured by the time of its look on a build machine and by its tests. No measurement shows the guard itself on a session machine at the fastest fill. When the guard ends nothing because no command holds more memory than the engine, the run shows one notice that says so.

**The settings.** `run.memory_guard` is on by default. `run.memory_guard_floor_mib` takes whole MiB from 128 to 2048 and defaults to 1024. `run.memory_guard_every_ms` takes whole ms from 50 to 500 and defaults to 100. `ham config set run.memory_guard off` switches the guard off for your runs. `ham`, the service, and the worker each refuse a value outside its bounds with a sentence. Nothing moves to the nearest bound. A run that `ham resume` or `/retry` starts keeps the settings of the run it comes from.

A stage of an older release does not know these settings. It refuses a run that carries one of them. `ham` then names the keys you set. It offers two ways out. Use `ham config unset` for each key or update the stage with `ham update`. If you keep the defaults, your run starts on the older stage as before.
### The model that names runs

Run names and run tags come from a small model, Claude Haiku 5.5 (Bedrock route `us.anthropic.claude-haiku-5-5`), called the utility model.
It answers the service's own helper calls, outside Cline, the coding engine.
With prompt help on, it also reads the prompt you typed when you press Ctrl-S on the New run screen, also when you then go back to the form; the section on prompt help above says what it does with it.
Its median answer takes 935 milliseconds.

It is not one of the eight models, and you cannot choose it.
It is not in the list that `ham models` prints.
`--model haiku`, the `HAMH_MODEL` variable and the `default_model` key refuse it, as they refuse any name outside the five.
Cline never uses it and keeps the model you chose.

It sees at most the first 2,000 and the last 1,000 characters of your prompt.

A prompt of up to 3,000 characters goes in whole.
When your prompt holds exactly one line that starts with `Task:`, outside a fenced code block, the model sees only the text after `Task:` on that line, so a shared header or a line that lists the tasks of other runs does not name the run; a task of fewer than 4 words keeps its seed name.
A prompt with no such line, or with two or more, goes as described above.
Known credential shapes, such as access keys and tokens, are hidden before the text is cut, so those credentials are not sent.
Other secrets are not hidden, so keep secrets out of your prompts.
It never sees your rules, your skills, your repository files or the conversation.

The same model also writes the topic and tech tags of a run; see [Tags](#tags).
For a tag it sees the excerpt of your whole prompt, also when the name sees only your `Task:` line.
It also sees a short list of your own tags, so that it can reuse your words.
The list holds up to 40 tags, the ones you use most among your 200 newest runs, each with the number of runs that hold it.
The list never holds a tag from another person's runs.
The list never holds a `project:` tag.
Once you have 50 or more runs, it leaves out a tag that 30 percent or more of them hold.
A tag you removed from a run does not count for that run.
A tech tag the model takes from that list is kept only when your prompt names it, so `tech:shell` stays off a run whose prompt names only JavaScript.

The service calls the model with the stage's own AWS account in the Regions described under [Accounts and Regions](../README.md#accounts-and-regions).
Whichever coding model you chose, that excerpt goes to Anthropic's Claude Haiku 5.5, and so does the list of your own tags when it writes tags.
With Claude Sonnet 5.5 or Claude Opus 5.5 this adds no new provider.
With GPT-6.1 Sol, GPT-6 Astra, GPT-6.2 Sol, GPT-6.2 Astra or GLM 5.3 it adds Anthropic as a second reader of the excerpt.

An operator can switch the model off for a stage at deploy; every run on that stage then keeps its seed name, gets no model tags and gets no suggestion of a clearer prompt. Claude Haiku 5.5 writes run names and tags and suggests a clearer
prompt only in us-east-1. A stage in us-west-2 deploys with the model off, so every run there keeps its seed name, gets no model tags and gets no suggestion of a clearer prompt. The setup plan says which case applies to your Region. An
operator can also switch one job of the model off with the deploy setting `HAMH_UTILITY_PURPOSES`, which lists the jobs that stay on. `HAMH_UTILITY_PURPOSES=run-name,prompt-help` switches only the tags off: names and prompt help continue, and
every run keeps its derived project and the tags you type. `HAMH_UTILITY_PURPOSES=run-name,run-tags` switches only prompt help off. `HAMH_UTILITY_PURPOSES=run-name` switches tags and prompt help off, and names continue. For names and tags
there is no switch for one user or one run; you switch prompt help off for yourself with `run.prompt_help`.
## Watching a run

Follow a run with:

```bash
ham watch [<runId>]
```

Without a run id, this follows your newest run.

To wait for the end of a run without its zip, add `--no-download`:

```bash
ham watch <runId> --no-download
```

The command follows the run in lines until it ends, on a terminal too, downloads nothing and returns the run's exit code.
`ham pull <runId>` downloads the zip later.

To read a run once and return, add `--once`:

```bash
ham watch <runId> --once --json
```

The command prints the line a follow prints first (in text mode followed by one `message <id> ...` line for each message you sent that the service lists), downloads nothing and returns the exit code of the run's state: 10 while the run is active, 0 when it is complete, 12 when it is blocked, as in the table of exit codes of `ham help`.
With `--json` the line is `{"run": ...}`: the run's state, with `savedCopy` (the time and the number of the newest saved copy of the work) and each agent's `turns`.
With `--json` the command also reads the run's own row of the run list, which the service filters by the run id and the run's creation time, and adds that row's `lastActivity`, `createdAt`, `session`, `name`, `nameSource`, `tags`, `baseRef` and `target`, written as `ham runs --json` writes them; a member the row lacks is left out (issue 1363).
If that read of the list fails or finds no row of the run (a run older than the stage's search index has none), the line has no `lastActivity`, `name`, `nameSource` or `tags`, takes `createdAt`, `session`, `baseRef` and `target` from the run itself, and is otherwise unchanged, with the same exit code.
Each agent's `lastSummary` is the live status line: the newest tool title or progress note of the run. After the work turn it can hold a note of the harness, such as the sentence that the repository's test commands ended, so it is not the engine's final message.
A run that has ended and delivered (its view names a zip or a pull request) also carries `finalMessage` (issue 1366): the engine's final message as `text`, with terminal controls and escape sequences removed and token-shaped strings shown as `[redacted]`, at most its first 6,000 characters, the bound of the pull request description; `chars`, the number of characters of the whole message; and `cut`, `true` when `text` is only the start of it.
The whole message is in EVIDENCE.md of the run's evidence zip (`ham pull <runId> --artifact evidence`). `finalMessage` is `null` when the run left no message or a blank one. When the message cannot be read, the line has no `finalMessage`, standard error says `ham: reading the final message: <error>`, and the exit code is still the code of the run's state.
The last line of a followed `ham watch <runId> --json`, the one with `exitCode`, carries the same `finalMessage` for such a run, from one read when the run has ended (issue 1385); no earlier line of the follow carries it. When the read fails, that line has no `finalMessage`, standard error says the same warning, and the exit code stays.
In `ham runs --json`, a row of a delivered run whose run id is letters and digits carries `finalMessageFrom` instead: the command that reads the message (see the members of `ham runs --json` below).
Without `--json` it is the status line below.
A script that waits for a run can read it this way every few minutes: the read asks the service about that one run, however many runs you have, and with `--json` the list read asks only for runs that hold the run id and were created at or after the run.

To read what a run has said so far and return, add `--events` (issue 1364):

```bash
ham watch [<runId>] --events [--tail <n>]
```

The command reads the run once, as `--once` does, and prints the events of its progress feed recorded so far, oldest first: your prompt, the tails of the engine's messages, one row per tool call and the run's notices, such as what it said about the memory of its session machine.
Each event starts a line with its role word (`you`, the engine's name, `tool` or `notice`) and its text; its further lines follow indented by two spaces, and a tool call shows its title and its status, such as `tool write_to_file: calc.py (completed)`.
With `--json` each event is one line `{"event": {...}}` with `id`, `role`, `kind` (`message`, `tool-call`, `notice` and the like), `head` and `body`, and `toolKind`, `status` and `truncated` when the event has them.
After the events it prints what `--once` prints for the same read: the state line comes right after the events, followed in text mode by the line of each message you sent, and with `--json` it is the one `{"run": ...}` line; it returns the exit code of that state without following the run or downloading anything.
`--tail <n>` keeps only the newest n events; n is a whole number of 1 or more, and a number larger than the count prints them all.
In text mode, standard error names the source once: `ham: progress feed only: ...`, the label of the run screen's transcript.
`--once` and `--no-download` beside `--events` change nothing. `--tail` without `--events`, a `--tail` that is not a whole number of 1 or more, `--tail` given twice, and `--events` or `--tail` beside `--session` are refused with exit code 2.
In the terminal app, `watch <runId>` opens the run, and `--no-download`, `--once` and `--events` are refused: they are options of a shell.

**The messages you sent to the run.** `ham watch` shows each message you sent with `ham say` (or from the app's message box), as the service's own record of it holds it (issue 1325).
Line mode prints one line for each message after the status line, and again when the state of a message changes: `message <messageId> accepted: waiting for Cline to finish its turn` while it waits, `message <messageId> delivered in turn 3` once agentd sent it to Cline, and `message <messageId> never sent: <why>` when it was withdrawn, rejected (for example `the run was ending`), replaced, could not be sent, or was delivered while Cline worked through its own follow-up rounds and the run ended before Cline reached it (the run's own sentence, `not read; the run ended before this message was reached`).
A message whose delivery is not known reads `may have reached Cline ...`, and a delivered one the run could not count reads `delivered in turn <n>, and may not have been read; ...`.
With `--json` the view carries them as `messages`: each with `messageId`, `mode`, `state` (the service's word, such as `pending` or `delivered`), `shown` (`accepted`, `delivered`, `never-sent` or `may-have-reached`), `deliveredTurn`, `reason` (the stored reason of a rejection, such as `run-sealed`), `why` and `status` (the line's words), each left out when it does not apply. The text of a message is never in them.
A followed watch reads the messages at most every 5 seconds and once more when the run ends; a read that takes longer than 2 seconds, or than what is left of the wait for the run's end record, is left and the watch goes on with what it showed before. A run you sent no message to shows nothing more, and so does a stage whose messages cannot be read.
`ham runs --json` carries the same `messages` list on each run you sent a message to; the plain `ham runs` prints none. For a message the engine never reached, the run's end also marks the service's record (it stays `delivered` in its turn, because the prompt did go out, and holds the run's sentence), so `ham runs --json` and `ham watch` both show `"shown": "never-sent"` with that sentence as `why`. A message delivered while nothing counted whether the engine reached it keeps an unmarked record: `ham watch` shows it `may-have-reached` from the run's end notice, with that notice's sentence as `why`, and `ham runs --json`, which reads no notice, shows it `delivered`. `why` alone does not mean the message never went out; `shown` says that.
`ham say` with the run's id and the switch `--status` prints the service's state of each message in its own words, one line per message, also for a run that has ended; a message the run's end marked not read reads never sent there too.

List your runs with:

```bash
ham runs
```

Runs appear newest first, with one line for each run:

```text
<runId>  <status> (<phase>)  <target>  <createdAt>  <name>
```

A run that has a name prints two spaces and the name after the creation time.
A run without a name prints the line without them.
Sort runs by `<createdAt>`, not by `<runId>`: a run id carries the time its Idempotency-Key was first received. A start refused while the stage was updated keeps that id, and a later start with the same key, such as `ham resume` of the same run, creates the run under it.
A run with tags prints two spaces and its tags in square brackets after the name (after the creation time when the run has no name).
For example, `[project:billing topic:csv-export]`; the tags are separated by single spaces.
The ended-early and needs-input notes come after the tags.
Between them, a paused, stalled or blocked run says why it stopped, for example `  blocked: the session ended before any work was saved`: the status and the sentence of the run's `statusReason`.
A run that a service of an older release blocked has no reason, and its line ends as before.
A run without tags prints no brackets.
Tags the service sent are cleaned like every string from the API, and at most 19 show.
The run id stays the first field, so `cut -d ' ' -f 1` still returns it.

With the option `--json`, `ham runs` adds `name` and `nameSource` to each run that has a name.
It also adds `tags`, an array of strings, to each run whose row has it, an empty array included.
It adds `model`, the model the run was started with, `outcome`, the label of how the run ended, and `lastActivity` to each run whose row has them. A run the model provider stopped also carries `providerDetail`, the provider's text as the line shows it.
For a run that has ended, `lastActivity` is the time the service recorded its end; if the service could not record it, the start time stays. For an active run it is the time of its newest event when the service could read it; otherwise the time it last recorded.
It adds `outcomeCode`, the word of how the run ended (for example `stopped_other` or `reported_done`, the `outcome` of `ham watch --json` and `ham pull --json`), to each run whose service recorded one; `outcome` stays the label.
A run that the goal loop's brake stopped also carries `goalStop` with `rule`, the brake's rule word, and `workFiles`, the number of files of the delivered work that differ from the run's base outside the harness's own records (left out when the tree could not be counted). A queue finds such runs from the list alone, without matching the words of the label. A run whose stop changed project files ends `complete`, and its exit code is 0.
A run whose `phase` reads `delivered` also carries `finalMessageFrom` (issue 1385): the command that reads the engine's final message, `ham watch <runId> --once --json`, with the row's run id. The list builds it from the row, so it sends no extra request. Only such a row whose run id is letters and digits has it.
A run whose summary records a switch (of route, of model, or of reasoning effort on the same model) also carries `endedOnModelId`, the model id the run ended on, and `modelSwitches`, how many switches its summary lists (at least 1); `model` stays the model the run was started with. When agentd restarts a dead engine and the engine loads its saved conversation, a load of the saved conversation on another route counts as one switch, and `endedOnModelId` names that route (issue 1384). A load on the route the run was on when the engine stopped counts as none; a load back on the chosen model after a switch counts as one, and `endedOnModelId` then names the chosen model. Both are present whenever a switch was recorded, also when the run ended back on the model it was started with, so a script compares `endedOnModelId` with `model`. A run with no switch carries neither, and neither does a run that ended before the service recorded these members (issue 1362).
It also adds `title`, the first line of the prompt, to each run whose row has it (issue 1299), cleaned like every string from the API; `ham runs --q <text>` finds a run by it.
A blocked run carries `statusReason`, `blocked: ` and the first 1,000 characters of its reason, and `resumeMode`, which reads `none`, as a paused or stalled run carries its own.
A held run that never started carries neither, and its line says that it did not start and what it waited for. The exception is a run queued with `--after` whose named run delivered with an outcome other than the one its engine reported done: it carries both, and its line also gives that reason.
If a held run waits for a stage update, its JSON entry carries `updateWaitSince`, the time it began waiting for the update, while it is held and after it ends without starting.
`nameSource` is `ai` for a name the model wrote and `seed` for a seed name.
An older service sends no `tags`; ham then prints no brackets and adds no member.

Runs ended early by the service have this added:

```text
  ended early: ...
```

The watch command polls events about once per second while events arrive. It waits up to five seconds when none do, and it reads only the event shards a run uses. It prints one line whenever the view changes:

```text
run <runId> <status> (<phase>) gates 0/0 met 0 agents 1 merges 0
```

Once a pull request exists, the line also includes:

```text
 pr <url>
```

A direct run has no gates or verdicts. Its numbers after gates, met and merges are always 0.

Current statuses are `active`, `complete`, `blocked` and `cleared`. Direct runs use these phases:

| Phase | Meaning |
| --- | --- |
| planning | The service writes `planning` when it creates the run. The session has not started yet. |
| green | Cline, the session engine, is working. |
| delivering | The service is packaging the result. |

The Runs screen and the run screen of the terminal app show a phase only while a run is `active`, and, for a `blocked` run, where it stopped.
A run that is `complete` or `cleared` shows no phase there, because the service keeps the last phase a run reached when it ends.
`ham runs` and `ham watch` print `delivered` for a run that delivered (`complete`, `paused` or `stalled`) whose stored phase is `delivering`, and every other pair as stored, except that `ham runs` prints `held` for an `active` run the stage holds (it waits for a time, another run or the stage's update). `ham watch --json` and `ham runs --json` write `delivered` as the lines do, and `ham runs --json` writes `held` as its line does.
After its list, `ham runs` prints the runway of your queue on standard error, and when the runway is below `run.runway_ask_hours` (24 hours by default) one more line that asks for more work; see [The runway of your queue](#the-runway-of-your-queue).

A blocked run prints:

```text
blocked: <reason>
```

This means the run could not deliver anything. `ham runs` ends the run's line with the same reason, and the note of the Runs screen says it for the selected run. A blocked run prints its card too, so you see where its work is: `Zip       n/a`, the `Saved` line when the run saved a copy of its work, and the `Tokens` line when the stage reported usage. The card of a run without a zip has no `Tests` line, because `ham` reads the test report from the zip.

While a run works, a line says when a copy of its work was saved:

```text
saved: a copy of the work at <time>; ham pull <runId> --snapshot downloads it
```

The line gives the time to the minute, with its time zone. It comes with the first copy and then at most once a minute. See "Your work is kept".

A workflow ended early by the service prints:

```text
ended early: <status> [<error>][: <cause>]
```

Here, the status is `ABORTED`, `FAILED` or `TIMED_OUT`.

On a terminal, starting or watching a run opens the dashboard. You can leave it while the run continues in AWS.

Return with:

```bash
ham watch <runId>
```

When the run ends, watch downloads the zip and prints the card. The download directory follows this order:

- `HAMH_DOWNLOAD_DIR`
- `downloadDir` in the config
- The current directory

Watch and start commands use these exit codes:

| Exit code | Meaning |
| --- | --- |
| 0 | Complete; a zip exists. |
| 10 | Still active; you left while it works. |
| 11 | paused: the run used its total time; its work was delivered and `ham resume` continues it. A run started with files that `ham` uploaded is the exception: `ham continue <runId>` with the same `--attach` continues it and uploads the files again. |
| 12 | blocked: the run ended without a delivery (`ham pull <runId> --snapshot` downloads its latest saved copy), or the stage refused the start because it has not allowed the repository, so no run exists |
| 13 | usage_limited |
| 14 | budget_limited |
| 15 | cleared |
| 16 | stalled: the run lost its progress, the goal loop stopped it for no progress with no file changed outside its records, or the model provider stopped it; its work was delivered and `ham resume` continues it. A run started with files that `ham` uploaded is the exception: `ham continue <runId>` with the same `--attach` continues it and uploads the files again. |
| 1 | Error before the status was known. |
| 2 | Usage error. |

Exit 0 does not mean Cline reported done.

With `--json`, an error that ends a command with exit 1 or 2 is also one JSON object on standard output, the last line there, for example `{"error":{"code":"not-found","message":"no run <run id> for this caller","httpStatus":404}}`. `code` is the stage's own code when the stage refused the call, `usage` for a usage error (exit 2), `stage-predates-route` when the stage is older than the command (`ham` says so in a sentence that names `ham update`, and `httpStatus` is the 404 the stage answered), and `error` when no stage answered (no stage URL, a network failure) or `ham` refused the command itself. `message` is the text of the line on standard error without its `ham: ` or `usage: `; for a refusal of the stage it is the stage's own message, without `HTTP 404:` and the `(not-found)` after it. Where `ham` says a refusal in a sentence of its own (a refused tag edit, a stage that declares the cost route without serving it), `message` is that sentence and `code` is the stage's. `httpStatus` is the HTTP status the stage answered and is absent when no stage answered, with one exception: a start request too large for one request that `ham` refuses itself, in the stage's words, carries `payload-too-large` with `httpStatus` 413 (`ham` refuses almost every such request earlier, as a usage error without `httpStatus`). On a run command (`watch`, `cancel`, `say`, `pull`, `clone`, `link`, `pr`, `tag`) code `not-found` means the stage has no such run for you; code `stage-predates-route` means the stage is older than the command, and `ham update` (or the stage's update) is the way on. Both keep exit 1, as every other error. The line on standard error and the exit codes are as without `--json`, and without `--json` nothing is printed on standard output. The local file commands (`ham config`, `ham engine`, `ham rules`, `ham lifecycle`), `ham pull --artifact findings`, `ham emptied`, `ham watch --session`, `ham doctor`, `ham update` and the terminal app keep their own output and print no such object. Where the answer of an exit 1 is itself the JSON line, no second object follows it: the result of `ham tag` with its `status`, the list of `ham decisions` with several backends when only some of them answered (its `partial` and `unread` say so), and a check of a start refused with reasons.

The card appears when the run is complete. It also appears when a pull request or zip exists, when the run is blocked, and when a run that ended in another way saved a copy of its work. `ham watch` can print the card before the outcome label reaches it. The label is always in the zip's `EVIDENCE.md`.

| Card line | Contents |
| --- | --- |
| Run | Run id, status and phase. On the dashboard, a run that is `complete` or `cleared` shows its status alone |
| Outcome | The label: `Cline reported done` or `Cline stopped: <reason>` |
| Detail | The specifics of the stop, when there are any. After model switches it begins "Ran on <model> after <n> switches." When nobody answered a question it begins "Nobody answered in N min, so the run finished with what exists." When you chose finish it begins "You chose to finish." It may also say "A fresh session could not start." |
| Model | The model you chose: its name and id, for example `Claude Sonnet 5.5 (global.anthropic.claude-sonnet-5-5)`. A run that switched models names the model it ended on in Detail |
| Session | The number of the run's last session, for a run that continued in a new session after the first one ended; for example `3 (the run continued in a new session 2 times)`. A run of one session has no such line |
| Lost | One row for each session the run lost, the newest three: the session, the last heartbeat the service received from it, when the service called it lost (600 seconds later), the session that started and the copy it started from. A session that was asked to end names that request in place of the heartbeat, and the next session can start from the files the service read back: `Lost      session 1: asked to end <time>; session 2 started from the files read back from session 1's storage`. A session lost after your cancel names the copy the run ended with. A run that lost no session has no such row |
| PR | Pull request link, or `n/a` |
| Zip | Local path, first 12 characters of sha256, bytes |
| Link | In line output (`ham watch` without a terminal, `ham pull`), the whole presigned link and its expiry on one line; with `ui.signed_links` off, the link without its signed query and its expiry, and `ham link <runId>` prints the whole link. On the dashboard, one short line: the host label, the zip name, the expiry in your local time and the keys `o open · d download`. The dashboard does not draw the link itself |
| Clone | The clone command. On the dashboard it reads `press C, or run: ham clone <runId>`, then shows the result of the clone |
| Push | The push command, `ham push <runId> <git-url>`, which sends the run's branch to another git repository. Shown whenever there is a zip |
| Saved | When the newest copy of the run's work was stored, what the copy is, and the command that downloads it, `ham pull <runId> --snapshot`. When the run goes on from or ended with files the service read back that are newer than that copy, the row says that the command downloads those newer files. Left out for a run that saved no copy |
| Tokens/USD | You see the token count and cost in US dollars as the stage reports them. Tokens add up input, output, and cache tokens used by the run's engine across all sessions. This includes the prompts that answer. This includes the goal-check rounds. This includes prompts that fail. Calls to the utility model that names and tags the run are outside this count. The line is left out when the stage reports no usage. USD reads `unknown` for a model the stage has no price for, and `at most <high>, at least <low>` when a session passed a model's long-context threshold in sum (see "Long-context prices"). A session that was stopped from outside, for example after a cancel that its session did not answer, reports no usage: its tokens are not in the total, and the line ends `; 1 session reported no usage and is not in this total` |
| Cache | Above the Tokens row: the part of the USD that prompt-cache writes and reads cost, when the stage split it out and it is above zero (see "The cache cost of a run"). Example: `Cache     write USD 0.10  read USD 0.04 (part of the USD above)` |
| Outside | On the delivery card, you see how many of the Tokens the engine uses outside the prompts that answer. These are tokens from goal-check rounds and prompts that fail. The service adds up the tokens of the answered prompts as the run's sessions report them. It gives that sum when every session whose usage is in the total reported one, and the number of the row is the total minus that sum. `ham watch` and `ham pull` print the row from that number, and the run screen shows it with the card. The number must be above zero. A prompt that ended because you cancelled the run counts as a prompt that answered: its tokens are in the Tokens row and not in this row, so a run that you cancelled before its one prompt answered has no `Outside` row. The service gives no sum when a session reported usage and no sum of its answered prompts, as a session of an older worker image does. Without the service's number, `ham watch` and `ham pull` print no `Outside` row, because they read no stored conversation. The run screen then takes the sum for answered prompts from the stored conversation. That row appears only when the stored conversation is complete and is read whole. The run screen opens a conversation at its end. For a run that delivered a zip, it then reads the earlier pages in the background until it has the first line. It reads one page a second. You do not have to scroll. The row appears when that read is done. For a long run, it appears some seconds after the card. The screen reads the pages only while a sum is still possible. This requires the run to have ended, the worker to have reported no loss, and no page to have reported a gap. Example: `Outside   213787 of these tokens were used outside the prompts that answered (goal-check rounds, failed prompts)` |

The Clone line gives this command:

```bash
ham clone <runId>
```

A direct run has no Evidence block. The Outcome line carries the label.

### The runway of your queue

After its list, `ham runs` prints one line on standard error that says how many hours of work your deployment has left and when that work is expected to run out (issue 1263). For example:

```text
runway: about 6.5 h (4 queued and working runs, each counted at 1.6 h, the measured median of the last 12 delivered runs from start request to end); the queue runs out at about <YYYY-MM-DD> 20:40 MST
```

The number is an estimate from the measured times of earlier runs, not a promise. `ham` works it out from the list it has just read, with no extra request and nothing stored:

- The runs it counts are your `active` runs: the ones that work, and the ones that are held. A probe run and a run whose cancel is recorded are not counted.
- Each counted run is counted at the median time of your last delivered runs (`complete`, `paused` or `stalled`), at most the 20 that ended last, probe runs left out. A run's time runs from its start request to its end, so a time the run was held or waited for the stage's update counts too. The line says how many runs the median was measured from.
- When no run has delivered yet, each run is counted at the 24-hour limit of a run, and the line says so: the list does not carry a run's own `--max-run-hours`.
- A working run counts that time less what it has already run, never less than nothing. A run held until a time counts from that time. A run held after another run counts from that run's expected end; it counts from now when that run has delivered, and is not counted when that run ended without delivering, because the stage will not start it.
- The stage starts every run that is ready at once, so the runs run side by side: the runway ends at the latest expected end, and is not the sum of the runs' times.
- The end is written in your local date and time. A runway of `0.0 h` says `the queue runs out now`, and a list with no queued or working run prints `runway: none queued`.
- With two backends or more, each deployment whose run list was read gets its own line, `runway <alias>: ...`, counted from its own runs. A backend whose run list could not be read gets no runway line: its line on standard error says why (`spare: not reachable: ...`, or `spare: its run list could not be read: ...`). With `--backend <alias>`, only that backend is read and gets a line, so a scoped list shows only its backend's runway (issue 1316): the list of `spare` alone prints no line of another backend, its runway is the one the merged `ham runs` prints for `spare`, counted from the same runs, and a list scoped to one alias of a stage that two aliases reach names only that alias (its entry has no `aliases` member).
- One deployment that `config.toml` names twice, under two aliases (for example the same stage through two addresses), gets one line that names both, `runway work, spare: ...`, and each of its runs is counted once. `ham` tells it from two stages by the runs: two backends whose lists hold a run in common, and of which neither holds an older run the other lacks, are one deployment (issue 1302; see "One stage under two aliases" in [Several backends](#several-backends)). Two such aliases of a stage with no run yet cannot be told apart and get a line each.

`ham runs --json` carries the same numbers as a `runway` object beside `runs`: `hours` (one decimal, the number of the line), `endsAt` (the expected end, written with `Z`; left out when none is queued), `runs` (the runs counted), `basis` (`median`, or `ceiling` for the limit of a run), `basisRuns` (the delivered runs measured, 0 for `ceiling`) and `basisSeconds` (the time each run is counted at). With two backends or more it carries a list `runways` of those objects, each with its `backend`, in place of `runway`; a list scoped with `--backend <alias>` carries the same list with the one entry of that backend, whose numbers are the ones of its entry in the merged list. The object of one deployment reached under two aliases has `backend` (the first alias) and `aliases` (every alias, in the order of `config.toml`). Neither holds the time it was read.

`ham runs --no-runway` leaves out the line and the JSON member. With one backend it prints what `ham runs` printed before the runway existed. With two backends or more it still names, on standard error, each backend that did not answer and each whose run list could not be read (`spare: its run list could not be read: ...`), because the list holds none of that backend's runs.

#### When the runway is short, `ham runs` asks for more work

When the runway is below `run.runway_ask_hours` hours (24 by default), `ham runs` prints one more line on standard error, right after the runway line (issue 1264). It compares the hours the runway line shows, so a runway of `about 24.0 h` asks nothing at 24. ham proposes no work: the line says what to type, and the prompt is yours. With queued or working runs it names the counted run that ends last:

```text
runway below 24 h: queue more work (ham "<prompt>" <target> --direct --after <runId> to start when it ends)
```

With nothing queued it reads:

```text
runway below 24 h: nothing queued: queue work (ham "<prompt>" <target> --direct)
```

Every such line starts with `runway below <N> h:`, so a script finds it by its first words; none starts with a run id.

To answer it, start the work with your own prompt and its target: in the line, `<target>` stands for `--repo cc:<name>`, `--new-repo cc:<name>` or `--s3-only`. With `--s3-only`:

- `ham "<prompt>" --s3-only --direct --after <runId>` starts the new run when that run delivers with the outcome its engine reported done. If that run ends any other way, the new run does not start and ends blocked with `did not start: ...` (see [Start a run later](#start-a-run-later)).
- `ham "<prompt>" --s3-only --direct --start-at <time>` does not depend on another run, and the same command without `--after` or `--start-at` starts now.
- With two backends or more, the ask is judged for each deployment on its own runway: each one whose runway is below the setting gets its own ask after its own runway line, `runway <alias> below 24 h: ...`, and the command names `--backend <alias>`. A deployment at or above the setting asks nothing, and a backend whose run list was not read asks nothing. So with `work` at 30 hours and `spare` at 5 hours, `ham runs` prints one ask, `runway spare below 24 h: ...`. One deployment under two aliases gets one ask that names both, `runway work, spare below 24 h: ...`, with `--backend work`.

To change when it asks, set the hours: `ham config set run.runway_ask_hours 12`, or the Runway ask row of the Settings screen. `0` switches the ask off; the most is 720. `ham runs` reads the setting each time it runs.

`ham runs --json` carries the ask as `runwayAsk` beside `runway` when the line would be printed: `belowHours` (the setting), `hours` (the runway's shown hours) and `after` (the id of the run that ends last; left out when nothing is queued). With two backends or more each entry of `runways` carries its own `runwayAsk`. `ham runs --no-runway` leaves out the runway, the ask and both members.

### Watching a session's runs

A coordinator that starts many runs, a person or an agent that acts for one, follows them all with one watch: start each run with `--session <name>`, then run

```bash
ham watch --session <name> [--once] [--heartbeat <seconds>] [--stale-after <seconds>]
ham watch --session <name> --oldest [--heartbeat <seconds>] [--stale-after <seconds>]
ham watch --session <name> --ack <runId>:<transitionId>
```

The stage keeps the session and the acknowledgments in the record of each run, so a watch that starts later, or a reader that was away, sees every transition nobody acknowledged: nothing depends on a watch having run while the run changed.
Each read asks the stage alone (with several backends, each backend's stage on its own; see "Several backends" below): your run list, then runs of the session, each by its own read and its harness events from their start. `--once` and the first read of a follow read every page of the list; `--once` then reads every run of the session; a read that the stage answers with 429 or a 5xx, or that a network error ends, is asked again, up to five attempts with a growing pause, the events read like the run's own read.
A follow's reads are bounded:

- after the first read, the list back to 5 minutes before the newest run the previous read listed, at most 10 pages of 100 runs; when the 10 pages do not reach back that far, the next read lists every page;
- at most 20 runs of the session a read, the runs read longest ago first, so a session of more runs is read in turn and a run is registered when it is first read;
- a run whose status is final (`complete` or `cleared`) is not read again once each of its transitions was printed with every record, or was printed and 10 minutes passed since the watch first saw it (a run that a cancel cleared gets no `run.completed`); every other run is read again, so a `blocked`, `usage_limited` or `budget_limited` run that a cancel clears later prints its `cleared`.

The list can be a moment behind: a run started in the last seconds shows on the next read, and a run's status and acknowledgments come from its own read, never from the list.

A transition is one change of a run, with an id that is the id of the record it comes from, so it never changes between reads:

| Kind | When | Id | Next command |
| --- | --- | --- | --- |
| `held` | the run waits for its `--start-at` time, its `--after` run or the stage's update (a start the stage queued while it was updated) | the run's `run.created` event | `ham watch <runId>` |
| `waiting` | the coding agent asks you a question | the question's request id | `ham watch <runId>` |
| `lost` | the stage lost a session of the run | that `run.waiting` event | `ham watch <runId>` |
| `paused`, `stalled` | the run stopped and delivered; the reason is its `statusReason` | its `goal.status` event | `ham resume <runId>` |
| `blocked` | the run ended without a delivery; the reason is its `goal.blocked` reason | its `goal.status` event | `ham pull <runId> --snapshot` |
| `usage_limited`, `budget_limited`, `cleared` | the run ended at a limit or was cleared | its `goal.status` event | `ham pull <runId> --snapshot` |
| `complete` | the run delivered | its `goal.status` event | `ham pull <runId>`, or `ham pull <runId> --artifact partial` for a partial zip |
| `stopped` | the stage cleared the run because its execution ended early (`run.aborted`); the reason is the line `ham runs` shows | that `run.aborted` event | `ham pull <runId> --snapshot` |

Only the harness's own records count. One change gives one transition: the `cleared` status of a run that `run.aborted` cleared is part of `stopped`, and a status the run holds twice in a row counts once.
A status transition carries the outcome and label of `run.completed`, the zip of the newest `delivery.ready` (its artifact id, SHA-256 and size, never a download link), the pull request link, and `missing`: the records it should have and has not yet (`run.completed`; the zip of a `complete`, `paused` or `stalled` run).
A follow prints such a transition when its records came or 30 seconds after it first saw the status; `--once` prints it as it is and names what is missing.
A follow that printed a transition with `missing` prints it once more, once, with the same id, when every record it named has come: a zip or a `run.completed` that lands late is shown, for a run whose status is final within 10 minutes of the first line. A second line carries no `missing`; until then the first line is the only one.
`ham pull <runId>` downloads the zip a transition names and checks its SHA-256.

The lines, one per line; with `--json` each is one object `{"session": <name>, <kind of line>: {...}}`, and these are all the kinds:

- `registered`: a run of the session, its id and status, once per run;
- `transition`: `runId`, `transitionId`, `kind`, `reason`, `outcome`, `label`, `zip`, `prUrl`, `missing`, `next`, `ack`, the command that acknowledges it, `key`, `<runId>:<transitionId>`, and `notice`, with `readiness` and `text` (see "Notices" below);
- `heartbeat`: every `--heartbeat` seconds (default 60), also while a read waits for the stage, `lastCompleteRead`, the counts `runs`, `open` and `outstanding`, and `silent`, the runs whose session the stage has heard nothing from for 150 seconds; a session no run carries says so. The counts of a run that is no longer read are those of its last read, so an acknowledgment of a run that has finished lowers `outstanding` in a later watch, not in this one;
- `stale`: no read completed for `--stale-after` seconds (default 300); it names the last complete read and what could not be read. It comes at that moment, whether a read still waits for the stage or the last one failed, so it comes at most `--stale-after` seconds plus one wait between reads (5 seconds) after the last complete read;
- `summary`: the last line of `--once`, with the counts;
- `empty`: the one line of `--once` for a session no run carries, with `message`, the sentence that names `--session <name>` on a start;
- `ack`: the answer of `--ack`, with `recorded` (false when the id was acknowledged before) and the run's `acks`.

Every text from the stage is cleaned like every other string from the API.
A harness that reads a command's lines as they come is woken by each line of the follow; one that waits for a command's end runs `--once` or `--oldest` instead.

#### Notices

Each `transition` line carries a notice (issue 1304): whether the run is ready for your next step or needs you, in `readiness`, and one sentence, `text`, that says what to do next.
The plain line puts it before `next:`, for example `; blocker: the run stalled before its work was done; ...`.

| Kind | `readiness` | What the notice says |
| --- | --- | --- |
| `complete` with a zip | `ready` | the run delivered that zip; `ham pull <runId>` downloads it, and your own review and checks decide what it is worth |
| `complete` without a zip | `not_ready`, then `blocker` | the zip is not there yet; once 30 seconds passed since the status was recorded, or since the watch first saw it, the run ended without a zip and `ham pull <runId> --snapshot` downloads its latest saved copy |
| `held` | `not_ready` | what it waits for (a time, the stage's update, or `held until run <runId> has delivered`); the stage starts it then, and the notice does not start it |
| `lost` | `not_ready` | the stage starts a new session by itself when the run has time left: from the files it read back from the lost session's storage when its checks leave no doubt, else from its latest saved copy, else from the run's first files; otherwise the run ends, which is a transition of its own |
| `waiting` | `blocker` | the run waits for your answer |
| `paused`, `stalled` | `blocker` | the run stopped before its work was done, whether its zip is there, and `ham resume <runId>` continues it (a run started with uploaded files: `ham continue <runId>` with the same `--attach`) |
| `blocked`, `usage_limited`, `budget_limited`, `cleared`, `stopped` | `blocker` | the run delivered nothing; `ham pull <runId> --snapshot` downloads its latest saved copy |

A notice reports readiness or a blocker and nothing more: it never moves a hold, never starts, resumes or acknowledges anything, never calls a run verified, tested or certified, and never stands in for your review, your tests or the stage's own checks.
The outcome label of a run stays the one in `label`.

**One key per notice.** `key` is `<runId>:<transitionId>`, the text `--ack` takes: both parts are ids of the stage's records, so every read of the same stage gives the same key.
A notice stays outstanding until it is acknowledged: a read before the `--ack`, or after an `--ack` that was lost on the way, prints the same key again, and a read after it never prints that key again.
An `--ack` of a key the stage already holds answers `recorded: false` and changes nothing.
Key your downstream check on `key`: start it only for a key you have not handled, and acknowledge the key once you have handled it, so a notice printed again starts no second check.

`--oldest` (issue 1251) is the form for a coordinator that acts on one transition at a time.
It reads the stage as a follow does, with the same reads, bounds, heartbeat lines and stale line, and prints no `registered` line.
As soon as the session holds a transition nobody acknowledged, it takes the oldest by its id (ties by run id); once that one's records came or 30 seconds passed since this call first saw it, it prints that one transition as one `transition` line, the object a follow prints with `--json`, and exits 0.
While the oldest waits for its records it prints no newer one, so the next call prints the same transition.
It picks only after it read every run of the session that the list names, so a session of more than 20 runs takes more than one read before it picks.
Until then it prints heartbeat lines; a session no run carries yet is waited for the same way, and its heartbeat says so.
It never prints a second transition and never acknowledges, so the loop is:

1. `ham watch --session <name> --oldest --json`: wait for a transition and read it;
2. act on it (its `next` names the command);
3. `ham watch --session <name> --ack <key>`, the `key` of that line (`<runId>:<transitionId>`);
4. back to 1.

A call before the `--ack` prints the same transition again; a call after it prints the next oldest.
Nothing has to be armed again: a run that ended before the call, a pause while no call ran and several runs that ended together each come with a call, oldest first.

`--ack <runId>:<transitionId>` records on the stage that you read that transition: later watches of the session, yours or another's, leave it out.
Before it sends the acknowledgment, `ham` reads the run and refuses an id that is no transition of that run as the stage answers it (exit 1, nothing recorded), so a mistyped id takes none of the run's 256 places.
The same id twice is recorded once, an acknowledgment never removes another transition or another run of the session, and a run keeps at most 256 acknowledged ids.
The stage refuses an acknowledgment that names a session the name rule refuses (400, with the rule and without the name), of a run that is not in the session (409 `not-watched`), of an id that is no transition id (400) and of a run that is not yours (404).

The watch only reads: its one request that changes anything is the POST of `--ack`.
It never downloads, resumes, retries, continues, cancels or answers a run, and never calls a run verified, tested or certified; a line asks you to look, and names the command that would.
In the terminal app's chat box, `watch --session` starts nothing and says it is a command of a shell.

**Several backends.** With two backends or more and no `--backend` (issue 1271), one watch covers the session's runs on every backend, so a coordinator whose runs work in several AWS accounts needs only one.
Each backend keeps its own runs of the session; nothing is shared between stages.

- Each backend is read on its own, with the reads and bounds above, at its own pace: a backend that is slow or does not answer holds up no other, and the lines of the others go on.
- Every line about a run names its backend: with `--json` a member `backend` in `registered`, `transition` and `ack`; in plain text ` on <alias>` after the run id, for example `session s1: run <runId> on work is in the session (active)`. Each transition is printed once.
- A `heartbeat` line has one part per backend (the first comes once the first read of every backend ended, or one `--heartbeat` after the start): its last complete read and its counts, or why its last read failed, for example `spare: the list of runs could not be read: ...`. With `--json` it carries the totals, `lastCompleteRead` (the oldest of the backends' last complete reads, `null` while one has none), `backends` (each with its own), `silent` (each run with its `backend`) and `failed` (each backend whose last read failed, with `error`).
- The stale rule holds for each backend: when one backend had no complete read for `--stale-after` seconds, the follow prints one `stale` line that names that backend (with `--json`, `backends`, each with `lastCompleteRead` and `error`) and exits 1, so no backend's transitions are missed in silence.
- `--once` reads every backend at once and prints the lines of every backend that answered, then the summary with each backend's counts (`backends`) and each backend that failed (`failed`, and in plain text `<alias>: <why>; nothing here says the runs of <alias> are fine`). It exits 0 only when every backend was read and the session has a run.
- `--oldest` picks the oldest transition nobody acknowledged across every backend, and only once every backend had a complete read of every run its list names; until then it waits and prints no newer one. Its one line names its backend.
- `--ack <runId>:<transitionId>` needs no `--backend`: it goes to the backend that holds the run, as every command about one run does.
- `--backend <alias>` watches that backend alone; with one backend, or with `--backend`, every line is what it is without backends.

Empty, stale and unreachable watches never exit 0:

| Exit | `ham watch --session <name> --once` | `ham watch --session <name>` | `ham watch --session <name> --oldest` | `--ack` |
| --- | --- | --- | --- | --- |
| 0 | the session has a run and every read succeeded (with several backends, every backend was read) | never: a follow runs until it is stale | it printed the oldest transition nobody acknowledged | the stage recorded it, or knew it |
| 1 | no run carries the session (the line names `--session <name>` on a start), or a read failed (the line names what could not be read; with several backends, the backend) | no complete read for `--stale-after` seconds (with several backends, of one backend) | no complete read for `--stale-after` seconds (with several backends, of one backend) | the id is no transition of the run, or the stage refused it, with its sentence |
| 2 | a usage error: `--session` with a run id, with `--no-download`, with `--events` or `--tail`, or with a bad name; `--session`, `--ack`, `--heartbeat`, `--stale-after` or `--oldest` given twice; `--ack` or `--oldest` without `--session`; `--ack` with `--once` or `--oldest`; `--oldest` with `--once`; `--heartbeat` or `--stale-after` outside 1 to 86,400 | the same | the same | the same |

A stage that predates session watches answers the acknowledgment with `no such route`; `ham` says the stage needs `ham update`.

## When Cline gets stuck: notifications and your answers

`ham`, the terminal app, runs Cline, a coding agent, on AWS.

During a run you can cancel it, send messages, start another chat on the same files and change the model.
Cancel with `ham cancel <runId>` or press Esc and then `c` twice in the dashboard.

agentd, which hosts Cline inside the microVM, asks you for help.
It asks when Cline stops and automatic recovery cannot help.
It keeps the Cline session and work tree alive.
The question arrives as a `needs-input` event.
Heartbeats continue while the run waits.
File snapshots continue every 15 seconds by default.

Automatic recovery runs before you get a question:
- Provider retries.
- Route and model switches.
- One resume.
- For some stops, one automatic fresh session.

The harness records how Cline stopped.
It never judges the work.
These endings never ask:
- "Cline reported done"
- Your own cancel.
- The run's time limit.
- A start-up failure.

### The recovery ladder at a glance

The harness tries cheap remedies first and asks you last. Model changes come last, and only for a provider fault.

1. **Retry:** The harness resumes using the model you chose. Each resume tells Cline to inspect the work tree and continue. That instruction uses one fixed sentence.
   - Timeout, throttle, 5xx answer, or cut stream: up to 3 resumes
   - The engine's own idle limit on the model you chose: 1 resume, then the next route (`run.idle_timeout_retries`, 0 to 6, never more than the 3; 0 moves to the next route at the first idle timeout)
   - The engine's own time limit on one model request: the try's detail and its progress line say that the limit is the engine's and that the provider returned no error. For Cline they name the limit the harness set for the run (the stage's silence limit less 120 s: 780,000 ms at the default 900 s). For OpenCode they give the value its text names (its wait for the response headers). They add how many seconds the engine sent nothing before it and how long the try ran. The files the try changed stay in the work tree. The run's `summary.json` sums the time of such tries in `timing.timedOutS`.
   - Pauses: 5 s, 10 s and 20 s plus jitter, a random extra bit
   - Provider's retry-after: can lengthen a pause to at most 120 s
   - Error that will not pass by itself: 1 resume
   - Content filter, full context window, or output limit: no resumes
   - Refused signature or credentials (HTTP 401 or the provider's authentication error): no resume and no switch, because every route uses the same credentials. An expired token is renewed by the harness and is retried, also with HTTP 401

2. **Cline's own stop:** The harness resumes once when either guard ends the prompt. It keeps the same model for this stop.
   - Loop guard: 5 identical tool calls in a row
   - Mistake limit: 6 failed tool calls in a row
   - Not counted by the loop guard: a wait that is sent again, which is an identical call after one that took at least 50 seconds with the default command time limit, for up to two hours

3. **Silence:** After 900 seconds (15 minutes) without output, the harness cancels the prompt. It resumes once. A second silence restarts Cline on the same files, with its saved conversation when Cline can load it, while the run still has its one automatic fresh session; after that, a silence asks you. The person who deploys the stage can change the 900 seconds (60 to 3600) with `HAMH_PROVIDER_SILENCE_S`. A run can set its own limit with `run.silence_minutes` or `--silence-minutes <minutes>` (whole minutes, 1 to 60), which wins over the stage's value for that run; unset means the stage's value. The engine's own limit on one silent model request is this limit less 120 seconds, never below 60 seconds, so at `run.silence_minutes` 1 and 2 it is held at 60 seconds.

4. **Fresh session:** The harness starts one fresh session after any of the failures below. This means a new Cline chat in the same work tree; after a restart of Cline (a death or a second silence), Cline first loads its saved conversation when it can, and the fresh chat starts only when it cannot. It starts with a short written summary of the harness's records.
   - Failures: provider refuses the saved conversation, class 4; Cline process died; or a second silence (Cline is restarted)
   - Summary limit: at most 36,000 bytes, about 12,000 tokens
   - Your requests: up to 3 fresh sessions with key s or `ham new-session` (`run.max_fresh_sessions` changes the number)

5. **Ask you:** When earlier remedies cannot help, a "Cline needs you" card appears. A bell sounds with the card. When nobody answers, the run finishes with existing work.
   - p: send a message in the same session; command: `ham say`
   - s: start a fresh session; command: `ham new-session`
   - m: try another model; command: `ham try-model`
   - f twice: finish; command: `ham finish`
   - Esc: close the typing screen and keep the question open
   - Command exits: 0 acknowledged, 1 error or not acknowledged, 2 usage
   - Command options: --input-wait and --no-wait
   - Questions per run: at most 3
   - Wait window: 30 minutes in the interactive terminal app
   - Wait window in scripts: 0, meaning no question
   - Unanswered question: the detail says the run finished with existing work

6. **Switch model:** Only a provider fault allows switching after the resumes of the first step run out. The harness tries at most 8 routes in the order below. When every route is down, the run waits and probes.
   - First: the other inference profile of your model, with 1 resume; then your route once more, when its last failure is at least 120 s old. With the default settings Claude Opus 5.5 gets up to 7 tries before another model.
   - Next: other models of the same vendor
   - Last: the remaining models

7. **Finish:** The run ends when nothing works or you choose finish. It finishes with what exists. The label keeps the original stop reason.

**What the label says:** A session that sends no heartbeat for 600 seconds is lost: the service starts a new session, and the run goes on. The new session starts from the files the service read back from the lost session's own storage when its checks leave no doubt, and from the last saved copy of the work otherwise. The label "Cline stopped: the session was lost" is the end of a run whose last session was lost when no new session started: it was lost session 3 in a row, the run had no time left, or the session's storage was read back nearly full. It is not the time-limit label. The service then delivers the files it read back from that session's storage when it chose them, and the detail says "The work is what the service read back from the session's storage after the session ended." Otherwise it delivers the last saved snapshot. The detail names it as the last saved snapshot. The detail also says when it was taken. The snapshot can lack up to about 15 seconds of file changes (the interval of `run.copy_every_seconds` or `run.copy_every_minutes` when one of them is set) plus the time one copy takes, or more for a repository whose copies take long or while the run says that a copy is late or could not be saved. Behind the sentence about the copy it delivers, the detail says how many files of the delivered copy differ from the engine's last commit and names the first of them, and `EVIDENCE.md` in the zip lists them under "The delivered copy". Without a snapshot and without files read back, the run ends blocked. Then `ham` exits 12, and no zip is delivered. Files the service read back and did not use stay in the stage's bucket: `ham pull <runId> --read-back <n>` downloads them.

### What you see

Open the dashboard in a terminal with `ham`.
You can also use `ham watch <runId>`.

A panel appears under the status block.
Its title is "Cline needs you · about N min left to answer".
N counts down from the expiry time agentd sent.
The countdown uses your own clock.
Under one minute, it reads "less than a minute left to answer".

When the run says the session that asks your question is asked to end, the panel's title reads "Cline needs you · its session was asked to end" in place of the minutes left. The run screen's status block and `ham watch` usually say "The open question was asked by that session: once it has ended, no answer reaches it. When the run has time left, a new session starts and asks again when it needs your answer." When that session would be the third lost session in a row, they say "The open question was asked by that session: once it has ended, no answer reaches it. It would be lost session 3 in a row, so the run would end and no new session would ask again." After your cancel is recorded, they say "The open question was asked by that session: once it has ended, no answer reaches it. You stopped the run, so no new session starts and nobody asks again." The run ends after 3 lost sessions in a row. Your answer choices stay the same. `ham say` sends your answer to the stage. It waits 20 seconds for the engine to take it. It sends the answer once more after 12 seconds. A session that has ended takes no answer. In that case, the command prints "queued, not acknowledged yet: the run may have ended; run: ham watch <runId>" and ends with exit code 1. Your answer belongs to that session's question. The service marks the session lost 600 seconds after its last heartbeat. That closes the question. The service starts a new session only when the run has time left and fewer than 3 sessions in a row were lost. When the service starts a new session, that session asks again when it needs your answer. Answer that question.

The panel shows these lines in order:

- The first line gives the reason and the numbers.
- For example: "Cline stopped its own prompt. 41 tool calls, 3 files changed."
- The next line explains the reason in plain words.
- The next section's table gives those explanations.
- "Last words:" shows Cline's last words.
- It shows at most 12 lines of 64 columns.
- "Files:" shows the first changed files.
- It lists up to 12 files.
- It adds "(+N more)" when more files changed.
- The key line is `p message · s fresh session · m other model · f f finish`.

Only offered keys appear.
When the chat cannot take another prompt, `p` and `m` disappear.
The terminal bell rings once for each new question. `ham config set ui.bell false` turns the bell off; the notification does not depend on it.
The Runs list rings once for a run that starts to wait; its first read makes no sound.
A question rings once in all: if it rang on the Runs list, opening the run does not ring it again, and if it rang on the run's screen, the next read of the Runs list does not ring it again.
A new question of the same run rings again.
With `HAMH_NOTIFY=1` (also `true` or `on`), or with `ham config set ui.notify true` when the variable is unset, a terminal notification `ham: Cline needs you (run <short id>)` is sent as well, but only while the window is not in front.
A terminal that sends no focus reports counts as in front, so it gets the bell only.
Inside tmux the notification is wrapped for tmux, which also needs `allow-passthrough on`.

The agents table shows "Needs your input: <title>" in its `LAST` column.
The Runs screen shows "needs input" under `STATUS` while waiting.
Its footer counts runs waiting for you.
For example: "2 runs · 1 needs input · needs input: <title>".

A narrow terminal replaces the panel with one line.
That line appears above the help line.
It carries "Cline needs you:" and the offered keys.
On a run of another engine the panel, its title, its notices and the lines of `ham watch` name that engine, for example "OpenCode needs you: OpenCode stopped its own prompt".

A fresh session adds `Session 2 · restarted from the work tree`.
This line appears in the status block.
The number is the session number.

The outage notice uses the same panel.
Its title is "Every model route is down".
Its text is "The run keeps probing until its time limit. c c stops it and delivers what exists."
Its numbers are "212 tool calls, 9 files changed so far."
It has no keys.

The panel disappears when the question closes.
A notice line keeps one of these outcomes:

- "answered: message sent to Cline"
- "answered: fresh session"
- "answered: other model"
- "answered: finish"
- "window closed: nobody answered"

If you are typing in the message box when the question closes, the draft stays.
The box title then reads "the question closed (...): Enter sends this as a message", with the same outcome words.
Enter sends the text as an ordinary message, and Cline is not waiting for it as an answer.
The words go away when you empty the box.

Without a terminal, `ham watch` uses line mode.
It prints each question once when it opens.

Example output (the values are illustrative):

```text
Cline needs you: Cline stopped its own prompt
  Cline ended the prompt itself, twice. Its guard stops after 5 identical tool
  calls; its mistake limit stops after 6 failed turns. The provider is fine.
  After this stop, the same chat stops again after one identical call. A fresh
  session starts both counts from zero.
  41 tool calls, 3 files changed.
  Last words: I will keep polling the build until it finishes, then append step
              4 to PROGRESS.md.
  Files: PROGRESS.md src/app.py tests/test_app.py
  about 27 min left to answer
  Answer with one of:
    ham say 01M4ZHFBV5SDX7J92E6YRH4QTW '<message>'            send a message to the same Cline session
    ham new-session 01M4ZHFBV5SDX7J92E6YRH4QTW ['<message>']  start a fresh Cline session on the same files
    ham try-model 01M4ZHFBV5SDX7J92E6YRH4QTW <model> ['<message>']  switch model (opus, sonnet)
    ham finish 01M4ZHFBV5SDX7J92E6YRH4QTW                    finish with what exists
```

The `try-model` line names each model the question offers by its alias. When the question offers two routes of one model, such as `us.anthropic.claude-opus-5-5` and `global.anthropic.claude-opus-5-5`, it names those routes by their ids, and `ham try-model` takes either id as typed.

Line mode prints one line when the question closes.
For example: "Question 1 closed: closed when nobody answered in time."
A fresh session prints "restarted from the work tree: session 2".
An open question adds " needs input: <title>" to the status line.

The outage notice prints "Notice: Every model route is down".
It also prints "No answer is needed. ham cancel <runId> stops the run and delivers what exists."

`ham runs` adds "  needs input: <title>" to waiting runs.
`ham watch --json` puts the question under `input`.
It puts the session count under `sessions`.

A `ham` that predates these questions cannot answer them.
It shows the question's one-line text as the agent's last line.
Update `ham`.

### The reasons Cline asks

| Code | What the card says | What it means |
| --- | --- | --- |
| `engine_stop` | Cline stopped its own prompt | Cline ended the prompt itself, twice. Its guard stops after 5 identical tool calls; its mistake limit stops after 6 failed turns. The provider is fine. After this stop, the same chat stops again after one identical call. A fresh session starts both counts from zero. |
| `no_changes` | Cline ended without changing files | Cline ended normally with a message, but no file differs from the start. Read its message: it may answer a question or give up on an impossible task. |
| `no_message` | Cline sent an empty message | Cline ended its turn with an empty message. You can send another prompt. |
| `output_limit` | The model reached its output limit | The model reached its maximum output length for one answer. You can send another prompt. |
| `request_limit` | Cline reached its request limit | Cline reached its model-request limit for one prompt. You can start a fresh session. |
| `refused` | The answer was refused or blocked | The model refused, or the provider's filter blocked the answer. You can change your prompt. |
| `replay_rejected` | The provider rejected the saved conversation | The harness already tried a fresh session once. More prompts in the same session fail the same way; choose a fresh session. |
| `context_full` | The conversation exceeds the context window | The conversation no longer fits the model's context window. The harness already tried a fresh session once; you can request another. |
| `provider_error` | The model provider failed | Retries and route switches could not fix the provider failure. You can finish with the existing work. |
| `cap_hit` | Automatic recovery reached its prompt cap | The harness stopped after 12 prompts in a row without a new tool call or changed file. You can supply another prompt. |
| `engine_died` | The Cline process stopped | The automatic fresh session did not help. Continuing is impossible; a fresh session starts a new process on the same files. |
| `silence` | Cline stopped sending output | Cline sent no output for 15 minutes, again after one resume. The process may be stuck; a fresh session starts a new process on the same files. |
| `other_stop` | Cline gave an unknown stop reason | The harness does not know Cline's stop reason. You can finish with the existing work. |
| `provider_outage` | Every model route is down | All routes have been down for 30 minutes. No answer is needed; probing continues until the time limit. `ham cancel` stops the run and delivers what exists. |
| `decision` | Cline asks you to choose | Cline stopped twice on the same BLOCKED line, and the line names options or a decision record. Send your choice with `ham say` and the run goes on, or end the run with `ham finish` and keep what exists. |

The panel never says the work failed or is done.
It says what happened to the run.
`engine_died` and `silence` cannot continue in the same chat.
The Cline process may be stuck or gone.
These reasons offer only a fresh session and finish.
`provider_outage` is an outage notice.
It takes no answer.
`decision` is no reason code of its own.
It is a `no_changes` question about a choice and offers the same actions.
A `ham` that does not know the word shows the card's title and question.

### What you can do

The dashboard offers four actions:

| Key | Action | What happens |
| --- | --- | --- |
| `p` | Continue with a prompt | Your text becomes the next prompt in the same chat. Cline keeps its history. Text is required: some text of at most 262,144 bytes. |
| `s` | Start a fresh chat | A new Cline session starts on the same files. Your text is optional. Cline gets the original task and why the last session stopped. It also gets a short summary and your text. |
| `m` | Choose another model | A list shows the models this run may use. These are the run's own routes. Pick with the arrow keys and Enter. Your text is optional. The chat continues on the new model. |
| `f` twice | Finish | The run ends with what exists. It delivers as usual. |

For `m` without text, Cline gets this fixed sentence:
> A previous attempt on this work tree was interrupted. Inspect the work tree and continue the task.

The typing screen opens for `p`, `s` and `m`.
For `m`, pick the model before the typing screen opens.
For `p`, its title is "Message to Cline, same session (Enter adds a line)".
The screen counts "N of 262,144 bytes".
For `s`, it says "Text is optional: Ctrl-S sends now, or type a message first."

`Enter` adds a line.
`Ctrl-S` sends.
`Esc` goes back.
It keeps the text you typed.
It leaves the question open.

The model list reads "Other model (↑↓ select · Enter choose)".
It also says "Cline keeps its conversation and continues on the model you choose."
Each model appears with its context size.
For example: "Claude Opus 5.5    ctx 1,000,000".

The first `f` shows "press f again to finish run <runId> with what exists".
The second `f` finishes the run.

A closed engine pipe can prevent another prompt.
A stall can prevent another prompt.
A passed deadline can prevent another prompt.
In these cases, `p` gives this line:
"Cline cannot take a message now: s starts a fresh session, f f finishes."
In these cases, `m` gives this line:
"Another model needs a live Cline session: s starts a fresh one, f f finishes."

Empty text is refused before sending.
Text over the limit is refused before sending.
The refusal shows the limits.

The outage notice has no keys.
Press Esc, then `c` twice to stop the run.

A message in the same chat keeps Cline's counts.
Cline's loop stop follows 5 identical tool calls in a row.
Its mistake stop follows 6 failed tool calls in a row.
After either stop, one more identical call stops that chat again.
A different call works.
A fresh chat starts both counts at zero.
After an `engine_stop` question, ask Cline to do something different, or start a fresh chat.

### Answering from the command line

The same four actions work without the terminal app:

```bash
ham say <runId> '<text>'
ham new-session <runId> ['<text>']
ham try-model <runId> <model> ['<text>']
ham finish <runId>
```

`ham say <runId> -` reads text from standard input.
`<model>` is a model id or alias: opus, sonnet, sol-6.1, astra-6, glm, fable, sol, astra.
It must be one of the models the question lists.

| Option | What it does |
| --- | --- |
| `--request <id>` | Names the question. By default, the command reads events to find the open question. |
| `--text <text>` | Gives the text when it starts with a dash. `ham say`, `ham new-session` and `ham try-model` take it. |
| `--no-wait` | Returns once the answer is queued. |
| `--next` | With no open question on an active run, sends the text as a message for after the current turn. On a run that waits to start (`--start-at`, `--after`) or whose session is starting, it queues the text for the run's first prompt. `ham say` takes it. |
| `--now` | With no open question on an active run, sends the text as a message that interrupts the current turn. A run that waits to start or whose session is starting has no turn to interrupt: `ham say` refuses it there and names `--next`. `ham say` takes it. |
| `--model <id\|alias>` | Sends the text as a message and runs Cline's next turn on that model (see "Switching the model during a run"). It goes after the current turn unless `--now` is given, and never with `--request`. `ham say` takes it. |
| `--json` | Prints one JSON line. |

Each command finds the open question and sends your answer.
It waits up to 20 seconds for Cline's acknowledgement.
Without acknowledgement within 12 seconds, it sends the same answer once more.
The question id makes the answer happen once.
A 200 or 202 from the service means queued, not applied.

| Exit code | Meaning |
| --- | --- |
| 0 | Cline took the answer, it was queued with `--no-wait`, or the service stored a message sent with `--next` or `--now`. |
| 1 | An error, or no acknowledgement. |
| 2 | Usage error. |

```text
$ ham say 01M4ZHFBV5SDX7J92E6YRH4QTW 'Run the sleeps in the background and poll the log.'
Cline took your message (same session).
$ ham try-model 01M4ZHFBV5SDX7J92E6YRH4QTW opus
Switched to Claude Opus 5.5. Cline took the fixed continue message.
$ ham new-session 01M4ZHFBV5SDX7J92E6YRH4QTW
Cline took your request: a fresh session starts on the same files.
$ ham finish 01M4ZHFBV5SDX7J92E6YRH4QTW
The run will finish with what exists.
$ ham say 01M4ZHFBV5SDX7J92E6YRH4QTW 'again'
ham: run 01M4ZHFBV5SDX7J92E6YRH4QTW is not waiting for you. Its last question was answered with finish.
```

**A message while Cline works.** When no question is open on a run that has not ended, `ham say <runId> '<text>' --next` sends the text to Cline as a message for after its current turn, as the app's chat does.
The same message answers a decision the run raised ahead (see "Decisions a run raises ahead"); `ham decisions` lists the open ones with the command for each.
Use `--now` instead to interrupt the current turn, as `/now` does; there is no preview, so write the message in full.
The command prints `message <messageId> for run <runId> is pending: waiting for Cline to finish its turn` (with `--now`: `waiting to interrupt Cline`), or with `--json` one line with `runId`, `messageId`, `mode`, `state` and `outcome`, and exits 0.
While the run's turn retries after a provider failure, the `--next` line goes on: `waiting for Cline to finish its turn; the turn retries after a provider failure (try <n> of <m>), and the message goes out with the next try`. The message goes out with that next try, after the service's sentence that asks Cline to continue; it does not wait for the whole chain of tries.
While the review round runs (the one prompt after Cline reported done, see “review.md and the review round”), the run still takes messages: a `--next` message waits for the round's turn to end and then goes to Cline as the next prompt, and a `--now` message does not cut the round short; it goes out after the round too (issue 1360). When the review round fails (the provider errs or the engine dies during it), the message is not delivered, and the run says so in a notice that names it. The run stops taking messages at its last check before it ends: after that, `ham say` exits 1 with `HTTP 409: the run is ending and takes no more messages; its work is delivered when the run ends, and a follow-up run can start from that result then (run-sealed)`, and nothing is stored. Once the run has ended, the service answers `run-finished` instead.
**Switching the model during a run.** `ham say <runId> '<text>' --model <id|alias>` sends the text as a message and asks that Cline's next turn, the one the message starts, runs on that model: an id or an alias of `ham models`, such as `sonnet`. The run switches the same Cline session before it sends the message, as it does when a model fails, so Cline keeps the conversation; the message goes out as a turn of its own, also while the run retries after a provider failure: it waits for the turn to end and does not go out with the next try, and the `ham say` line says `...; the turn retries after a provider failure (try <n> of <m>), and the message waits for the turn to end, then goes out as a turn of its own on the model it asks for`. Only the message's own turn moves the run: a message the service refuses, and one you withdraw before it goes out, changes no model. The switch is recorded: the run card shows "Switched to another model (switch <n>): <model> to <model>, as you asked.", `summary.json` lists it among the switches with the class `requested`, and the model is the run's preferred model for the rest of the session and for a fresh session the run starts on the same worker (it moves to the model before its first prompt); a session that replaces one the stage lost starts on the run's own model again. The model must be one the run can switch to (the run's own model, its other route, and the models the stage lists for it) and, when the run has an approved list, a model on it. The service refuses another with HTTP 422 in one sentence, `Model <id> is not on this run's approved model list (<list>), so the run does not use it.` (code `model-not-allowed`) or `Model <id> is not one of the models this run can switch to (<routes>), so the run stays on its model.` (code `model-not-a-route`), and stores nothing. A name `ham models` does not know is refused before anything is sent. A run whose worker image the service has recorded as one from before the switch cannot switch models: the service refuses the message with HTTP 409 in one sentence, `This run's Cline started on an older worker that cannot switch models, so the message was not sent; send it again without --model, or start a new run on the model you want.` (code `no-model-switch`), and stores nothing. A run that keeps one worker version and has no record of its own worker image is judged by the worker image the stage recorded for that version, and is refused the same way when that image is one from before the switch (issue 1391). Only a run for which the stage holds neither record is taken as before: a run that keeps a version made before the stage recorded worker images, or a run that follows the stage's current worker and has not started a session since the stage was updated. Its older worker can set the switch aside: the message then goes out on the model the run is on.

**The approved model list.** `run.allowed_models` limits your runs to the models you approve: `ham config set run.allowed_models opus,sonnet` (ids or aliases separated by commas; `ham` stores the full ids). A run you start afterwards sends the list with its request. A start whose model is not on the list is refused before anything is sent, in the sentence above, and the service refuses it too. A running run never moves to a model off the list when a model fails: the routes of other models are left out of its routes. A `--model` message for such a model is refused. A model on the list counts with its other routes (the `us.` and `global.` profiles of one model). `ham config unset run.allowed_models` removes the list; without it every model the run may use stays allowed, as before.

**A message to a run that waits to start.** A run started with `--start-at` or `--after` that has not started yet takes `--next` too (issue 1257): the service stores the message, and the run's first prompt carries it after the task, under a line that says you sent it before the run started. The command prints `message <messageId> for run <runId> is pending: waiting for the run to start: the run has not started, and Cline gets it with its first prompt`, its `--json` line adds `status` with the same words, and `ham say <runId> --status` shows them too. One message goes out with the first prompt; a second one goes out after the first turn, as on any run. You can withdraw a waiting message, and a run that never starts ends its waiting messages `rejected`. `--now` to such a run exits 1 with `run <runId> has not started yet: there is no turn to interrupt; --next queues the text for the run's first prompt` and sends nothing. A run whose session is starting answers the same way: between the moment the stage starts a run (at once, or when a waiting run's moment comes) and the moment its first session is up, a `--next` message waits for the run's first prompt and is delivered in turn 1, and the service refuses `--now` with `no-live-session` in words that say the run has not started its first session yet and name `--next`. A message sent while the session starts prints the usual words, `waiting for Cline to finish its turn`, and the first prompt takes it; a run that fails before its first session ends its waiting messages `rejected`.
`ham say` with the run's id followed by the switch `--status` (and no text) shows each message you sent to the run, also after the run has ended: one line `message <messageId> for run <runId> is <state>: <words>` for each, where `<state>` is the state the control plane stored and, after it in brackets, the reason it stored (for example `is rejected (run-sealed): not sent: the run was ending` for a message the run's end rejected before it went out). A delivered message that the run's end marked not read, because the engine never reached it, reads `is delivered: never sent: <the run's sentence>`, as `ham watch` and `ham runs --json` show it; another delivered message reads `is delivered: delivered in turn <k>`. With `--json` it prints one line for each message with `runId`, `messageId`, `mode`, `state`, `reason` (when the control plane stored one) and `status`, the words of the line. It takes no text and no other option, and a run with no message prints `run <runId> has no message`.
Without `--next` or `--now`, `ham say` only answers a question: with none open it exits 1 with `run <runId> is not waiting for you.` and sends nothing, so an answer sent twice reaches Cline once.
When the run's session takes messages, that line ends with the switches to use, unless the last question ended the run.
A message is refused, and nothing is sent, while a question is open (answer it without the switch), on a run that has ended, and after a finish, the run's time limit, a cancel or the end of the run closed the last question, because no turn follows.
When the service's answer to a message is lost, the command names the message id and says that sending the text again makes a second message.
`--next` and `--now` go neither together nor with `--request`.

Only the run's owner can answer.
Each question has an id.
Your answer names that id.
A late or repeated answer cannot act twice.
A second, different answer gets "this question was already answered with <action>".
An answer after the window closes is refused.
An answer for a finished run gets "run-finished".

### How long a run waits

The interactive `ham` terminal app asks for up to 30 minutes.
You can change the wait with these settings:

| Setting | How to use it |
| --- | --- |
| `--input-wait <minutes>` | Add it to `ham "<prompt>" --direct`. Use whole minutes, 0 to 43200. |
| `input_wait_minutes` | Use `ham config set input_wait_minutes 10`. |
| `HAMH_INPUT_WAIT` | Set this environment variable. |

The order is flag, then `HAMH_INPUT_WAIT`, then config, then default.
The terminal app default is 30 minutes.
Commands without a terminal default to 0, including scripts.
A value of 0 means no question.
The client sends nothing for 0, and the service default is also no question.
The automatic remedies of the next paragraphs still run.

The run's time limit is 7 hours 45 minutes.
The window uses the smaller of two amounts.
The first amount is your wait.
The second is the run's remaining time less 15 minutes.
A wait of 1 minute is honoured as 1 minute.

The 5 minute minimum concerns the run's remaining life.
Subtract the 15 minute margin from that remaining life.
With less than 5 minutes left afterward, no question opens.

The window starts when the question opens.
The panel counts the minutes left on your own clock.
It uses the expiry time agentd sent.

A wait value of 0 means no question.
The automatic remedies still run.

Class 4 means a refused conversation.
The provider may reject the saved history.
The conversation may no longer fit the context.
A class 4 stop gets one automatic fresh session.
A dead Cline process also gets one automatic fresh session.
After 15 minutes of silence, the harness resumes once.
These remedies need no window because they ask nobody.

A run asks at most 3 times.
You may request at most 3 fresh chats in one run.
Separately, the harness may start 1 fresh chat on its own.

### When nobody answers

When the answer window ends, the run finishes with what exists.
The original stop label stays.
For example: "Cline stopped: it ended its turn without changing a file".

The detail begins:
```text
Nobody answered in N min, so the run finished with what exists.
```
`N` is the time actually waited, at least 1 min.

Press `f` twice or use `ham finish` to finish.
The original stop label stays.
The detail begins "You chose to finish."

Use `ham cancel` or press Esc and then `c` twice to cancel.
The label becomes "Cline stopped: you stopped the run".

Delivery includes the commit and the zip.
Repository runs also deliver the pull request.

Closed questions stay in the run's history.
Open questions stay visible when you return to the run.

If chat cannot continue after a fresh session fails, the detail adds:
```text
A fresh session could not start.
```

### The fresh session

A fresh session starts a new Cline chat.
It uses the same work tree.
The files stay.
Cline's earlier history is left behind.

The harness sends a new-session request to the running Cline process.
It restarts the process only when Cline died or hung.
The fresh session uses the model chosen when you started the run.
The route ladder starts again at that model.

The harness starts one fresh session on its own per run.
A provider rejecting the saved conversation can trigger it.
A conversation exceeding the context window can trigger it.
A dead Cline process can trigger it.
Every hosted run gets this remedy, including a wait of 0.
Cline stops its loop after 5 identical tool calls in a row.
Cline also stops after 6 failed tool calls in a row.
Those stops never trigger automatic fresh sessions, which would hide loops.
The harness resumes once, then asks when the wait allows.
After 15 minutes of silence, it cancels the prompt and resumes once.
A second silence restarts Cline by itself, as after a crash, while the run's one automatic fresh session is left.
After that, a silence asks you when the wait allows.

Cline receives these details in a fresh session:
- The original task's head and tail.
- The messages you sent to the run that were delivered before appear in the order you sent them, marked as delivered in an earlier session, as your own words. In a long run, the service supplies the messages from before the current session. They come as a quoted record only when the service could not give them. A message that `ham` shows as `may have reached Cline` follows the delivered messages, as your own words. It is marked as handed to an earlier session and not confirmed as delivered.
- Why the last session stopped.
- The attempt count and tool call count.
- The git log and diff summary since the base commit.
- The changed files.
- The titles of the last 30 tool calls.
- Cline's last message.
- A top-level `PROGRESS.md`, if one exists.
- The tail of a failing test run.
- The tail of Cline's error output.
- The text you typed.

The details come from facts the harness recorded.
Secrets are removed.
The summary uses at most about 12,000 tokens (36,000 bytes).
An oversized summary loses whole sections, starting with the last.

The prompt contains a short part, at most 6,000 bytes.
Full notes stay in a microVM directory beside the work tree.
That directory is outside the repository.
The notes never enter the commit, zip, or pull request.
An audit copy goes to S3:
`runs/<runId>/agents/direct/turns/1/fresh-session-<n>.md`
That copy is not delivered.

The dashboard shows `Session 2 · restarted from the work tree`.
The number counts sessions.
`ham watch` prints `restarted from the work tree: session 2`.
The card and `summary.json` add up the tokens your run's engine uses across all sessions. This includes the goal-check rounds and prompts that fail. No answered prompt reports those tokens.

### When every model route is down

After every route stays down for 30 minutes, one notice appears.
Its text is `Every model route is down`.
It needs no answer and has no keys.
The run keeps waiting and probing until its time limit.
Use `ham cancel` or press Esc and then `c` twice to stop.
The run delivers what exists.
The notice closes when a route answers again.

### What the record shows

`summary.json` is in the zip's evidence.
It also sits under `runs/<runId>/agents/direct/turns/1/`.
It lists `interventions`, records of questions.
Each records the number, reason, and time open.
Each also records how it ended and the action.
It records your text's byte length.
It never records your text.
It lists `freshSessions`, records of fresh sessions.
Each records the number, reason, and trigger: `harness` or `user`.
Each records whether the process restarted and the digest size.
At most 8 entries of each kind are listed.

Attempts have two kinds besides the first prompt:
- `instruction`: first prompt after your message.
- `fresh_session`: first prompt of a fresh chat.

These are `turn.progress` events, shown by `ham watch --json`:
- `needs-input`
- `input-received`
- `input-ignored`
- `input-closed`
- `new-session`

Your text stays only in the control item and Cline's chat.
That chat is inside the microVM.
Your text is absent from `summary.json`, events, and logs.

At every stop, agentd writes a redacted record, also when the run has no answer window.
It contains the last 40 tool calls, with trimmed inputs and outputs.
It contains Cline's last 3 messages.
It also contains counts of identical and failed calls.
Its size is at most 64 KiB.
It goes to the stage bucket at:
`runs/<runId>/agents/direct/turns/1/stop-digest-<n>.json`
It helps people investigate a stop.
`ham` does not download it.

### Notifications and follow-up runs

Waiting runs have no email, Slack, or phone notification.
Notifications use the bell, dashboard, `ham watch`, and `ham runs`.
Keep the dashboard or `ham watch` open.
You can also check `ham runs`.

A run that ends is over: you cannot type a new prompt into the same session. To go on from the delivered code, start a follow-up run with `ham continue <runId> '<prompt>'`, or type your text in the run screen of the finished run and press Enter twice (see "The message box" and "Start a follow-up run"). A follow-up run is a new run.

## Decisions a run raises ahead

A run asks you a question only when Cline stops (see "When Cline gets stuck").
Some choices are yours long before that: what the product does, what is in scope, a trade-off between your own goals, or an access or account that only you have.
With the lifecycle pack (issue 1262, pack 1.26.0), Cline writes such a choice down as soon as it sees it coming, and keeps working on its own pick.
A record never stops, pauses or slows the run.
A question of how to do the work (the design, the tools, the tests) is no decision of yours: Cline settles it and notes it in `.ham/research/`.

### The record

Each decision is one file, `.ham/decisions/<slug>.md` in the run's repository (`<slug>` is lower-case letters, digits and `-`).
It follows the records folder like every record (see "Where the lifecycle records go"): a folder that `.ham/records` names takes the place of `.ham`, and `off` writes none.
The file holds these lines, in this order, each at the start of its line:

```text
Question: Ship the export as CSV or as JSON first?
Options:
- csv: the finance team can open it today
- json: the API clients get it first
Pick: csv
Needed by: 2026-12-11T09:00Z
Without an answer: the run ships CSV and leaves JSON for a follow-up
```

`Pick:` is the option the run works on now.
`Needed by:` is the time, in UTC, when the work needs your answer; Cline aims to write the record about 24 hours before that.
`Without an answer:` says what the run does if no answer comes by then.
When your answer reaches the run, Cline adds a line `Answer: <your answer in a few words>` and follows it.
A record with an `Answer:` line is closed.

agentd reads the folder at each turn end and once more when the engine has stopped, and sends the records to the stage when they changed.
The stage keeps the newest set of each run: at most 16 records, each at most 768 bytes of text.
A longer record is cut and shows that it was cut; the file in the run's repository has all of it.
A record is Cline's text: it changes no status, makes no link and no outcome label.

### Read the open decisions

```bash
ham decisions
ham decisions --json
ham decisions --download open-decisions.md
```

`ham decisions` lists the open decisions of your runs, the earliest `Needed by:` time first, then by run id and path.
A record whose time is not a UTC time of the form above comes after the timed ones, shown as written.
Each row names the run, the record's path, the question, the options, the pick, the time, what happens without an answer and how to answer it.
`--json` prints the stage's answer as one JSON document.
`--download <file>` writes every open decision to that one Markdown file and writes no other file.
A stage that predates the list says so in one sentence that names `ham update`, and the command exits 1.

With two backends or more (see [Several backends](#several-backends)), `ham decisions` asks every backend at once, gives each 15 seconds, and lists the decisions of every backend that answered, in the order of `config.toml`, each one with its backend after the run id:

```text
run <runId> on work  .ham/decisions/market.md
  Question: Which market first?
  ...
run <runId> on spare  .ham/decisions/account.md
  ...
```

`--json` gives each decision a `backend` member; `--download` adds a `- Backend:` line to each section.
A backend that could not be read gets one line on standard error, for example `lab: its decisions could not be read: <why>` (a stage that predates the list names `ham update` there), and the decisions of the other backends are still listed.
`--json` then also carries `partial: true` and `unread`, one `backend` and `reason` for each backend that was not read; the list on standard output ends with the line that some runs could not be read, and the `--download` file says so too, also when the backends that answered hold no decision.
The command then exits 1, the code it gives when its one backend cannot be read, so a script does not take a list with a backend missing for a whole one; it exits 0 when every backend answered.
`--backend <alias>` reads that one backend and prints what a client with one backend prints.
A client with one backend prints exactly what it printed before.

### Answer a decision

The answer is a message to the run, the same as any other:

```bash
ham say <runId> '<your answer>'
```

This works while the run works (see "A message while Cline works"); Cline takes the message at the end of its turn, adds the `Answer:` line and follows it.
A run that has ended has no session to take a message, so `ham decisions` shows `ham continue <runId> '<your answer>'` for it: a follow-up run starts from the delivered work with your answer as its prompt.

### Turn it off

The rule and the record's lines are in the pack's files on your machine: `10-lifecycle.md` (the paragraph `Decisions.`) and the `lifecycle-delivery` skill.
Edit or remove the paragraph to change or stop it; `ham rules init` keeps a file you edited.
`ham rules init --pack none` installs no pack, and a run then raises no decisions.
The quick flow (`run.lifecycle_flow quick`) writes no records and raises none.

## What your runs cost

The stage prices the tokens your runs' turns reported with a price table that is part of its code, `crates/control-api/src/cost/prices.json`: US dollars per million tokens of input, cache write, cache read and output, one row per model, each with the model card or AWS Price List entry it comes from.
It is an estimate. The Bedrock bill of your AWS account is the authority.
A model with no row counts its tokens and shows its price as unknown.

### Read the totals

```bash
ham costs
ham costs --by run
ham costs --by day --since <first day> --until <last day>
ham costs --json
```

`ham costs` prints one row per model, the default, or per run (`--by run`) or per day (`--by day`). Each row shows the tokens (input, output, cache read and cache write together), the US dollars, and the part of the dollars that prompt-cache writes and reads cost. A `total` row follows.
A run counts on the day it was created, read as Coordinated Universal Time: the day its start was submitted, also for a run held with `--start-at` or `--after` that started later. `--since` and `--until` take such days (`YYYY-MM-DD`, both included).
Under the table, `ham costs` names the price table's version and says that the bill is the authority.
When the stage could not read or price one of your runs, your runs were more than it reads in one answer (10 pages of 100 runs), or it could not read them all within its time limit (12 seconds), it says the totals are lower bounds.
Under the table, `ham costs` also says how many sessions reported no usage (a session that was stopped from outside reports none) and how many runs have no reported usage yet (a run whose first session still works): their tokens are in no row.
With several backends in your config, `ham costs` reads every backend at once, as `ham runs` does, gives each 15 seconds, and adds their totals: one row per run of every backend, and the rows of one model or one day added up. It names the backends it read; a backend that did not answer is named with the reason, and the totals are then lower bounds. `--backend <alias>` reads one backend.
Only your own runs are counted.
`--json` prints the stage's answer as one JSON document. In it, a row's `usd` is the high end of a range, and `ranges.byRun`, `ranges.byModel` and `ranges.byDay` give the low ends of the rows that are ranges (see Long-context prices).
A stage that does not serve the totals says so in one sentence that names `ham update`, and the command exits 1.

### Long-context prices

Some models bill a whole request at a higher rate when its input passes a threshold (issue 21).
GPT-6.1 Sol, GPT-6 Astra, GPT-6.2 Sol and GPT-6.2 Astra do above 272,000 input tokens: GPT-6.1 Sol and GPT-6.2 Sol rise from $2.20 input and $11.00 output to $4.40 and $16.50 per million tokens, GPT-6 Astra from $11.00 and $55.00 to $22.00 and $82.50, and GPT-6.2 Astra from $8.80 and $44.00 to $17.60 and $66.00, with the cache rates doubled. The price table holds these rates as the row's `tier`, with the model card or the AWS Price List they come from (issue 1290 for the GPT-6.2 rows). The Claude rows and the GLM 5.3 row have no such tier.
The stage stores the usage of each turn as one sum over the turn's requests, not the size of each request. So it judges each turn by its whole prompt (input, cache reads and cache writes):

- A turn at or below the threshold cannot hold a request above it. It is priced at the base rate, and that price is exact.
- A turn above the threshold may hold long requests or only short ones. Its cost is a range: the base rate is the least it can cost, and the higher rate the most.

The range exists because the size of each request is not recorded yet; a later release will record it and price each request exactly.
It fires often: each request of a session sends the conversation again as cache reads, so a session of a model with a tier passes 272,000 prompt tokens in sum after a few long-conversation requests, even when no single request comes near the threshold.
The delivery card shows such a run as `USD at most <high>, at least <low>`, and the run screen's header as `$<low> to $<high>`.
`ham watch --json` and `ham pull --json` write the low end as `usd` and the high end as `usdHigh`.
`ham costs` shows such a row's USD as `<low> to <high>` and says why under the table; a table without such a row says nothing about ranges.
The bill is somewhere in the range: it is the low end when no single request passed the threshold.

### The cache cost of a run

Each new prompt and each goal-check round can write the conversation to the prompt cache, and cache writes cost more than reads.
The delivery card shows that part of the price on its own row, above the Tokens row, when it is above zero:

```text
Cache     write USD 0.10  read USD 0.04 (part of the USD above)
Tokens    1200000  USD 1.54
```

A run with no cache cost, and one the stage could not price, has no `Cache` row; its Tokens row is the one it always was.

## The goal loop

Your first prompt goes to Cline exactly as you typed it, after the harness's short block on how the run delivers. Cline's goal plugin then runs the goal loop by default. When Cline's first run ends, the plugin sends follow-up prompts by itself and asks Cline whether the goal is complete. The goal is your first prompt: the harness writes it as the goal, followed by a short rule of its own. If this task has a goal card (the lifecycle pack writes it as GOAL.md in `.ham/lifecycle`, or where `.ham/records` says), its numbered checks show when the goal is met. A prompt of more than about 1,450 bytes is not repeated in the goal: the goal then names the request that started the run. `ham resume` adds a paragraph about the earlier run to your prompt, and that paragraph is no part of the goal. A message you send to a working run goes to Cline as you typed it. `ham config set run.prompt_as_goal off` gives Cline the fixed goal of earlier versions, "Finish the task you were given.", with the same rule. In a follow-up of a run that reported done, the card of that run is not in the work tree, so the task has a card only when Cline writes one. Your run stays open while Cline works through the prompts, and `ham watch` keeps showing Cline's tool calls and messages.

Each message you send while the loop runs becomes part of the goal, and a message whose first word is Stop ends the loop after Cline has answered it, unless the next word makes Stop part of a noun such as "stop words" (see "Messages to a working Cline"). With `run.prompt_as_goal = false` neither happens: the goal stays the fixed sentence, and a message that begins with Stop is an ordinary message.

The loop ends when Cline calls its goal-complete tool after one of those prompts and that round ends with a message. The card then says “Cline reported done”, which does not say the work is good.

The harness ends a run on its own only when the loop stalls. It never counts rounds or tokens. These are the stalls. The card names each one by a rule word. The detail names it too, in a sentence of its own after the first, such as `Rule: blocked-twice.`, for every stall but `round-no-progress`, whose detail says what Cline did in the round:

- `blocked-twice`: Cline's last line is the same `BLOCKED:` line in two rounds in a row.
- `text-only-stall`: Three rounds in a row have no tool call and no changed file.
- `no-progress`: Five rounds in a row changed no file.
- `dead-loop`: The loop stopped and two continue messages in a row changed nothing. A loop that stopped gets one continue message first.
- `unfinished-claim`: Cline called its goal-complete tool, but the round after the call did not end completed with a message. The stop says how that round ended: `but its round ended failed with the error "<error>"` names the round's own error (one line, secret-looking values hidden, cut at a word to 200 characters), `but its round ended failed` names its status when the round recorded no error or one the harness cannot quote, and `but its round ended with no message` is a round that completed without one. The run delivered and stays `complete`; `ham runs --json` shows `statusReason` as `unfinished_claim: ` followed by that stop, and `resumeMode` `none` (issue 1324). The run's label and the card show the start of the error: where they cut it, the quote closes with an ellipsis inside it (`…"`), and `statusReason` in `ham runs --json` holds all of it.
- `goal-cleared`: The goal left the loop's state and Cline never completed it.
- `round-no-progress`: Inside one long round, Cline makes 30 tool calls in a row with no changed file and no new text, or 20 minutes pass with no changed file after at least 10 tool calls. A loop that polls this way never ends a round, so the round rules cannot see it. A try that a provider failure ended (the engine's request timeout, a throttle, a 5xx answer) does not count: the 30 calls and the 20 minutes start again with the resume that follows it, so the time of a failed try never adds to the next one. The check leaves the lifecycle records out (the goal card, the log and the other files in `.ham/lifecycle`, or in the folder that `.ham/records` names): when only they were written in that stretch, the stop text says “only the records changed” in place of “no file changed”. The detail reads “The harness ended the run: Cline made no progress in 30 tool calls in a row: no file changed and no new text appeared. Next: ham pull <runId> or ham continue <runId> '<prompt>'.” One long build or test run is one or two calls and is never cut. Cline can only wait for a test run of 25 minutes by starting it in the background and polling it with `sleep` and `tail` calls, so while the harness sees a command running, the calls that come after it started do not count and their time is left out of the 20 minutes. It sees a command as processes of Cline's user, other than Cline itself and what ran when the session began, that use at least 5 percent of one CPU, and it counts a call as a wait only when those processes began at least five seconds before the call. It counts the CPU of the processes and of the children they waited for, so a test run that starts a short-lived process for every test is seen. A job does not use the CPU evenly: a test run can wait for one timeout after another. So the harness also asks whether the processes used that share of a CPU over the last 30 minutes (or the stall window when that is longer; a stage changes it with `AGENTD_GOAL_COMMAND_WINDOW_S`, and 0 judges each moment alone; no key of yours makes it shorter than 30 minutes, `run.stall_window_minutes` above 30 makes it longer and `run.command_grace_minutes` 0 turns the look off), and a job that did its work and then does nothing for that long is no longer seen as running. A model that reads and plans before it edits makes no file change for as long as the task is large, so the harness also leaves out a tool call that brought something new: its input is unlike that of every earlier call of the run, its answer has at least 3 lines that no earlier answer had (the echo of the command that the shell tool puts back into its answer is not part of the answer), and the call succeeded. Up to 100 such calls between two changed files are left out (`run.stall_new_calls`, `AGENTD_GOAL_NEW_CALLS`; 0 counts every call, as before), and a changed file gives the allowance back. A call that repeats an earlier one, a call whose answer an earlier call already got or differs from it in a line or two (a poll that words its check differently each time and gets the same answer, or one that prints the time), a failed call, a call whose answer the engine did not send and every call beyond the allowance are counted, so a loop of identical reads, a poll of an idle session and a run that keeps failing end as they did. The 20 minutes end a run only when the calls counted as no progress are at least half of the window's calls, so a run that reads, investigates or plans for an hour goes on while most of its calls bring something new. One half sits between two groups of stops: the runs of new work that the 20 minutes ended counted at most 32.7 percent of their calls, and the polling loops 95 percent and up. Its cost: after a long reading stretch, a loop that writes text between its polls runs until its counted calls reach the ones that brought something new, at most as many more calls as the allowance (`run.stall_new_calls`, 100 by default). The stop text for the 20 minutes says how many calls were counted: “Cline made no progress in 20 minutes: no file changed and 20 of 30 tool calls counted as no progress”. Its two numbers are the ones the half is judged on: the calls counted as no progress and all the calls of the window, which begins at the last changed file, at the resume after a provider failure or at the last stretch the busy CPU counted as progress, so the share it shows is always at least one half. The run's events say when the rule is held back for a command and when it counts calls again. A command that a call starts and waits for is Cline's own work and its call counts, so a loop that runs the failing test suite again and again is still ended at 30 calls or 20 minutes. A command that waits on the network and uses almost no CPU for longer than that window looks idle. A job that uses CPU and was started earlier also protects a later call that has nothing to do with it, until the two-hour limit below ends the run. A command does not hold the run for ever: after two hours with no changed file, counted from the later of the last changed file and the start of the newest command Cline waits for, or after four hours from the last changed file whatever commands start, the run ends with “… made no progress in 2 hours: a command was running, but no file changed.” (or “in 4 hours” for the cap). The detail then names the rule that fired, says when a command was still running that its check is unfinished, and names `run.command_grace_minutes` and `--command-grace-minutes <minutes>`; Cline's last turn names the rule too. A change of the lifecycle records alone resets neither clock. While Cline waits for helper agents (calls of its `spawn_agent` tool that have not been answered), the harness pauses the 20 minutes and counts none of the calls that arrive. The reviewers of the lifecycle review read files for longer than the window, they cannot change the tree, and their calls arrive on the same stream as Cline's own, so a run that is waiting for them is not polling. The pause has two bounds. The two hours count from the last changed file whatever the helpers do (`run.command_grace_minutes` moves them; 0 gives the stop of the 20 minutes back), and a helper call that is not answered by then ends the run with “… a helper agent call stayed open, but no file changed.” A call that repeats an input more often than once for each helper begun since the last changed file, plus once, ends the run after 30 such calls with “… a helper agent kept repeating the same calls, and no file changed.” When the last helper call is answered the 20 minutes go on from the time that was not paused. When this rule ends a run, Cline first gets one last turn of at most two minutes to write its final message; its answer is the run's final message and the stop text and label are the rule's. A long build can only be waited for with short commands such as `sleep 60; tail build.log`, and a cold build of the ham-e2e tests takes 36 minutes on two vCPUs. So the harness also reads the busy time of the machine (the user, nice and system times of `/proc/stat`) and takes off what agentd and Cline's own processes used (Cline itself, also in an `instances` session where Cline runs as the user nobody, and the server an engine such as OpenCode runs its session in); what is left is what commands, builds and tests used. When that was at least 50 percent of one CPU (`AGENTD_STALL_BUSY_PCT`, 0 to 1000; 0 switches this signal off) over the stretch being judged, the stretch counts as progress and both counts start again. The stretch is the window of 20 minutes, or for the 30 calls the time since a file last changed; at least 30 seconds of readings are needed, so a burst of calls is not excused. The run's events say when the rule is held back for the CPU. A stop that the rule still makes says in its detail whether the CPU was idle or how busy it was (“CPU idle.”, “CPU busy at 30 percent.”), how long helper agents were open and how many calls came in that time, and ends with the commands to run next: `ham pull <runId>` for the files as they were when the run ended and `ham continue <runId> '<prompt>'` for a follow-up run. The label carries the first sentence only. The CPU cannot tell a wait from repeated work, so a loop that runs a failing test suite again and again counts as progress until the two-hour limit below. The signal is off when `run.command_grace_minutes` is 0, when the stage's `AGENTD_GOAL_COMMAND` is off, and where Cline has no user of its own. You move the limits with the keys `run.stall_calls` (30), `run.stall_window_minutes` (20), `run.stall_min_calls` (10), `run.command_grace_minutes` (120; 0 does not look for running commands) and `run.final_message` (on) in `config.toml` (see “Your settings”). `--stall-window-minutes <minutes>` moves the window for one run and `--command-grace-minutes <minutes>` the grace (see “Options for one run”). Only a change in the checkout counts as progress: a file the run writes outside it, such as a probe under `/tmp`, does not, and neither does a file the repository ignores; a note in `.ham/research` counts and is delivered with the work. An operator moves the stage's defaults with `AGENTD_GOAL_ROUND_CALLS`, `AGENTD_GOAL_ROUND_WINDOW_S`, `AGENTD_GOAL_ROUND_MIN_CALLS`, `AGENTD_GOAL_COMMAND_GRACE_S`, `AGENTD_GOAL_COMMAND`, `AGENTD_GOAL_COMMAND_WINDOW_S`, `AGENTD_GOAL_FINAL` and `AGENTD_GOAL_FINAL_S`.

The detail of such a stop begins “The harness ended the run:”. When there is a `BLOCKED:` line, the detail ends with it after `Its words:`, whole when the detail holds it; a longer line is cut at a word and ends with `…`, and the sentence before `Its words:` says that Cline's last message in `EVIDENCE.md` holds the whole line. The label of this stop reads “Cline stopped: the harness ended the run (…)”, with the first sentence of the detail, the rule, in the brackets (see below). The 900-second silence limit and the run deadline still apply during the loop.

What status such a run ends in depends on the rule and on the files it changed. A run that `round-no-progress`, `no-progress`, `text-only-stall` or `dead-loop` ended, and that changed no file outside its own records, ends `stalled`, not `complete`. The records are the goal card, the run log, the red records, the research notes and the context index in `.ham/lifecycle`, `.ham/research` and `.ham/context`, the same folders of a folder `.ham/records` names, and the `.ham/records` file itself (a file or folder named `records` in a folder it names is a file of your project and counts). The folders are those `.ham/records` named when the run started: a run that writes or changes the file does not move them. A file the run left uncommitted counts as changed. The reason reads `no_progress: the harness ended the run because Cline made no progress (rule <rule>), and no file changed outside the run's records`. `ham runs` shows `stalled (delivered)` and that sentence after `stalled:`, `ham runs --json` shows it as `statusReason`, `ham watch` and `ham pull` print `stalled (delivered)` on the `Run` line of the card, and `ham watch` exits with 16. The Runs screen shows the `~` mark and the sentence in its note. A run whose stop changed a file of the project, a run that the other rules ended, a run whose files could not be counted, a run whose final files could not be saved (its delivery is the newest saved copy, not the tree that was counted), and a run whose clean-checkout test report met an object another writer had stored first end `complete` with the same label, as before. A refusal of the run's final files and a cancel that no session answered keep their ends. The zip, the pull request and the saved copies stay, and `ham pull <runId> --snapshot` downloads the newest copy as for every run. `ham resume <runId>` continues such a run from the code it delivered. A run started with files that `ham` uploaded is the exception: `ham continue <runId>` with the same `--attach` continues it and uploads the files again.

When the run has an answer window (`--input-wait` above 0; the terminal app gives 30 minutes, scripts give 0) and Cline stops on a question without changing a file, the run asks you the question before it ends. This holds for the stalls `blocked-twice`, `text-only-stall`, `no-progress` and `dead-loop`: the question card shows Cline's last message, as for any stop that changed no file. When you answer with a message, Cline gets it in the same session, the goal is set again and the loop goes on. An answer that asks for a fresh session sets the goal again in that session. The run asks only when nothing changed: when Cline had changed a file (files it wrote and then put back as they were count as no change), or its last answered prompt ended for another reason than a finished turn (for example an output limit, a refusal, a request limit, or a stop by the engine), the run asks nothing and ends with the stall's words. When you choose finish, nobody answers in time, or the run has no question or time left, it ends with the stall's words as above. When the run's time limit comes while the question is open, the run ends at its time limit. With no answer window the run ends at the stall as before.

The run also asks when Cline ends two rounds in a row with the same `BLOCKED:` line that names options, also when it changed files (issue 1338). The line names options when it names a file of the run's decisions folder (a file `.ham/decisions/<name>`, or one in the folder that `.ham/records` names; any regular file there, a `.patch` as well as a decision record `.ham/decisions/<slug>.md`), two option labels such as `option A` and `option B`, or `either` and later ` or `. The question says `decision`, its card is titled "Cline asks you to choose", and it shows Cline's last message and the changed files. `ham decisions` lists the `.md` records of that folder while the run waits; another file the line names, such as a `.patch`, still opens the question but is not listed. Answer with `ham say <runId> '<your choice>'`: Cline gets it in the same session, the goal is set again and the loop goes on. A `BLOCKED:` line that names no options, a run with no answer window or `--input-wait 0`, finish and a window nobody answers end with the stall's words, as above. The window is your `--input-wait`, and the run's question budget and time limit apply as for every question.

If Cline does not claim the goal, or the plugin files do not match their lock, you get a plain run: one prompt, as before. The operator can switch the loop off for a whole stage with `AGENTD_GOAL=off`. You can switch it off for one run with `--goal off` (see "Options for one run" under "Your rules").

When the harness ends a run by one of the stalls above, the run screen shows a card titled "goal loop stopped by the harness" and `ham watch` prints the same lines once. The card names the rule, says how many rounds the loop ran and how the last one ended, shows Cline's own `BLOCKED:` line when there is one, and gives the command that starts a follow-up from the code the run delivered: `ham continue <runId> '<what Cline should do next>'`. The card is built from the goal loop's own events. The worker writes the count of rounds at most once in a few seconds, so when the rule's sentence counts more rounds in a row than the last count, such as "3 rounds in a row" after a count of 1, the card says "The goal loop ran at least 3 rounds" and names the count the events last gave. It never says the work was checked; Cline decides when its work is done.

### The goal loop on OpenCode

The harness drives the loop.
Each prompt is one round.
After a round without a claim, the harness sends "Are you sure you have completed the goal?"
That prompt and the continue prompt quote the goal, which is your first prompt and the harness's short rule, with the messages you sent after it; the first round is your prompt alone.
It then sends a continue prompt.
There is no cap on rounds.
After a message whose first word is Stop (see “Messages to a working Cline”), the harness sends no prompt after OpenCode's answer, the review prompt included, unless `run.prompt_as_goal` is off.

The claim line `GOAL COMPLETE <nonce>: <summary>` is the last line of the final message.
The nonce is made for the run.
It appears only in the harness's own prompts.
The claim line counts only in a round started by one of those prompts.
Text in a repository file or a web page is no claim.

The stall rules work as they do for Cline.
The helper-agent wait works as it does for Cline.
The card reads "OpenCode reported done" when a claim ends the turn with a message and at least one changed file.
This is the same condition as Cline's.

OpenCode's own `/goal` command is not used because over `opencode acp` it returns at once without reporting the loop, keeps its state only in the engine's database, and pauses itself after 50 rounds.

## Reading the outcome label

The service records how Cline stopped. It writes one label as frozen text. The label does not judge the work.

Only one label says “Cline reported done”. It requires the stop reason `end_turn`. Cline's final message must also contain some text. At least one file must also have changed. “Cline stopped: it ended its turn without changing a file” means no file changed.

The harness reads no message, so Cline giving up after it changed at least one file still reads “Cline reported done”. Read Cline's last message in `EVIDENCE.md` before you trust the label.

### Where to read it

- The first line of the pull request description.
- The “Outcome” row in `EVIDENCE.md` inside the zip.
- The `label` field in `evidence/direct.json` inside the zip. Its `outcome` field holds the wire word.
- The `run.completed` event, which the service stores with the run. Its payload has `outcome`, `label` and `detail` fields.
- The Outcome line of the `ham` card, the end of the last status line of `ham watch` (`outcome: ...`), and the `label`, `outcome` and `detail` fields of the `run` object of `ham watch --json` (`ham pull --json` has them at the top level), with `goalStop` beside them when the goal loop's brake ended the run. `ham` prints the label exactly as the service wrote it.
- The model a run ran on after a switch: the `run` object of `ham watch --json` and `ham watch --once --json` keeps the chosen model in `model` and `modelId`, and a run whose session recorded a switch adds `modelSwitches`, the number of switches that session's summary lists, with `modelInUseId`, the model id the run is on now, while it goes on, or `endedOnModelId`, the model id it ended on, once it has ended. `ham` reads them from the run's switch events, not from `detail`, so they are there also for a run that ended before the service recorded them for `ham runs --json` (issue 1362). A load of the saved conversation on another route counts as one switch, as in `ham runs --json`, and its notice line says why the run is on that route (issue 1384).

### The 15 labels

| Label | When it appears |
| --- | --- |
| Cline reported done | Cline ended its turn normally and wrote a final message. At least one file changed. |
| Cline did not start | Something failed before the prompt was sent. The request fetch or repository restore failed. Engine setup or the rules check failed. Or Cline did not report the requested model. Or the stage refused an `instances` start because the repository has a container signal, so no session ran. |
| Cline stopped: it ended its turn without a message | Cline ended its turn normally with an empty final message. |
| Cline stopped: it reached the output limit | The model reached its maximum output length. |
| Cline stopped: it reached its request limit | Cline reached its request limit for one turn. |
| Cline stopped: the model refused | The model refused. |
| Cline stopped: you stopped the run | You cancelled the run. Or Cline ignored cancellation for 10 seconds. |
| Cline stopped: Cline ended the run itself | Cline ended the run without being asked. Its loop guard stops after 5 identical tool calls in a row, and its mistake limit stops after 6 failed tool calls in a row. The harness resumes the same session once on the same model, never switches the model, and then asks you what to do. The detail names which of the two stops it was. |
| Cline stopped: the model provider failed | Bedrock, the model provider, returned an error after Cline's retries, after the harness resumed the work up to three times and after it tried the other routes. See "When the model provider fails". |
| Cline stopped: the Cline process failed | Cline closed its output or broke the protocol. |
| Cline stopped: no output for the silence limit | Cline produced no output for 900 seconds (15 minutes). Longer thinking without output is cut off. |
| Cline stopped: the run reached its time limit | The deadline arrived: up to 27,900 seconds, 7 hours 45 minutes. |
| Cline stopped: the engine reported an unknown stop reason | Any other stop reason. |
| Cline stopped: the harness ended the run (…) | The goal loop's stall rules ended the run (see “The goal loop”), or the session's disk was full (see “When the session disk is full”), or its storage refused writes (see “When the session's storage refuses writes”). The brackets hold the rule or the cause; the detail begins “The harness ended the run:”. For a stall it quotes Cline's own `BLOCKED:` line when there is one. |
| Cline stopped: the session was lost | The run's last session sent no heartbeat for 600 seconds, or workflow state failed, and no new session started: it was lost session 3 in a row, the run had no time left, or the session's storage was read back nearly full. The service delivers the last saved snapshot, and the detail says so and names the files of that copy that differ from the engine's last commit. With nothing saved, the run ends blocked and delivers no zip. A lost session that a new session follows sets no label: the run goes on. |
| Cline stopped: it ended its turn without changing a file | Cline ended its turn normally with a final message, but no file differs between the base commit and the delivered head. The zip holds the unchanged repository and no pull request is opened. |

A short detail follows the label. It comes from Cline or the harness, the service's run machinery. The detail has at most 1,000 characters. AWS key ids and session secrets are removed.

### Observations beside the label

The harness can also record a fact it read at the end of a run, next to the label. It is a recorded observation. It never says the work is good, and the label does not change. There are three. The first is `last_log_entry_red`. The lifecycle pack asks Cline to log every test run in the file `LOG.md` in `.ham/lifecycle`, or where `.ham/records` says. When the last test run of that log exited with a non-zero code, or reported failed tests while its note does not say `PASS` for itself, the harness records the sentence “The last test run in the run log is red: pytest exited 1 and 2 failed.” in the run's summary (`observations`) and in the `run.completed` event. A run of the pack's self-check or scanner kit, and a run that the note `(at BASE)` places at the base commit (the review round runs its new tests there to see them fail), are no test runs, so the harness reads past them to the last test run, as the self-check's own LC-5 does. A green last test run, a NOT RUN entry, or no log records nothing. The sentence is a fact about the log. It does not say that the delivered code fails or passes.

The second is `untracked_files_left_out`. Before the session ends, the harness commits the files Cline left. A file that Cline never added to git and that the delivery's secret scan flags is left out of that commit (see "The pull request"). The card then shows one line, with the warning marker, such as “The harness did not commit 26 files that the engine never added to git, because the secret scan flags them as possible secrets (generic-api-key): records/sessions/session-0001.json and 25 more. The copy of the run's end holds them: `ham pull <runId> --snapshot`.”

The third is `self_check_not_run`. The lifecycle pack's last step is the self-check, `lifecycle_check.py`. When the time limit ends a run (the label is “Cline stopped: the run reached its time limit”) before the run log holds a `RUN` or `NOT RUN` row of `lifecycle_check.py`, the card shows one line, such as “The self-check did not run: the run reached its time limit before the run log had a row of lifecycle_check.py. The red record folder of the run's records holds no red record.” The count is the `.txt` files directly in `.ham/lifecycle/red`, or where `.ham/records` says, the self-check's own count for its red-first check. The harness does not run the self-check itself. The line appears only when the run log exists and the records are on. A session that hands a long run over to the next one, and every other end, show no such line. EVIDENCE.md in the zip does not carry it.

Cline can stop halfway while the run still ends `complete`. When something was saved, the zip exists and exit is 0. The label tells you how Cline stopped.

A run ends `blocked` only when nothing could be delivered. Its exit code is 12.

### Score a run against its story

A stage owner can ask Amazon Bedrock AgentCore Evaluations for a score of one finished run. The score is a judge model's reading of the run's stored conversation, beside the label and the tests. It changes no outcome label, no event and nothing in the zip.

Run it from a checkout of this repository, with your AWS CLI profile named in `accounts.json` and the stage file the live runners read (`profile`, `region`, `harnessBucket`):

```bash
HAMH_AWS_PROFILE=<your AWS CLI profile> python3 --run <runId> --stage-file <stage file> --dry-run --transcript <folder>
HAMH_AWS_PROFILE=<your AWS CLI profile> python3 --run <runId> --stage-file <stage file> [--evaluator Builtin.Helpfulness] [--prompt-file <story>]
```

The second line checks that your credentials belong to the account of the profile, reads the conversation of the run's last turn from the stage bucket (only that turn is read and scored: the turns of earlier sessions are left out), reads the account's Bedrock data-retention mode and asks one evaluator. It prints the score, the label and the explanation of each result, the evaluator, the Region and the mode. The default evaluator is `Builtin.GoalSuccessRate`: whether the session met the goal of the user's prompt. `--prompt-file` gives the story when it differs from the run's first prompt. A profile that no entry of `accounts.json` names is refused before any call. The script creates no resource in the account; the AWS reference of the call names none, and no live call has checked that. AgentCore Evaluations bills each evaluator call and the judge model's tokens.

What the score shows: how a judge model rates the conversation, the prompts, the engine's replies and its tool calls with their arguments and results, against the goal of the prompt.

What it cannot show:

- It does not establish that the code is right. The tests in a clean checkout of the delivered code and the hidden checks of a task do that.
- The trace holds messages and tool calls. It holds none of the engine's thoughts, because the stored conversation keeps none, and it lists no tool definitions.
- Only the last turn of the run is scored. A run that went on in a new session (its prompt deadline came, or a session was lost) has earlier turns, and the score does not read them.
- Long arguments and results are cut, and secret-shaped values are masked, so the judge reads less than the session held. The masking hides the secret shapes that the service hides in the stored conversation; a secret in another shape or encoding is not hidden.
- One score is one model's judgement of one run.

## Getting your code

### Pull the zip

Download the newest zip with:

```bash
ham pull <runId>
```

The newest zip is the default artifact. Pull downloads it in 16 MiB ranges, 4 at a time. Downloads first go into `<file>.part`. One download at a time writes that file, and a lock file `<file>.part.lock` beside it shows which. A second download of the same artifact, in another shell or from the terminal app, waits for the first and then keeps the file the first one checked.

Repeat the same command to resume an unchanged file. Pull checks SHA-256 against the stored value before renaming it. An expired link returning `HTTP 403` is replaced once. Pull then prints the card.

These flags select other artifacts:

| Flag | What it downloads |
| --- | --- |
| `--artifact evidence` | Evidence zip: `EVIDENCE.md`, `evidence/`, `RISK.md` and the manifest. No source. |
| `--artifact findings` | For a review run: its `review/FINDINGS.md` and a record that binds it to the reviewed run's base and proposed head (see "Review runs"). |
| `--artifact bundle:<taskId>` | Not used by current runs. |
| `--artifact log:<agentId>` | Not used by current runs. |
| `--artifact partial` | Nothing on a direct run. |

If the file does not exist yet, pull prints:

```text
no matching artifact; the run has none yet
```

The source zip name is `<repo>-<runId>-<sha7>.zip`. The evidence zip name is `<repo>-<runId>-<sha7>-evidence.zip`.

Here, `<repo>` is the CodeCommit repository name, or `s3-only`.

### Your work is kept

While a run works, ham keeps a copy of its latest work in your account. However a run ends, one command downloads the latest work.

The command is `ham pull <runId> --snapshot`. It works while the run works and after it ended: complete, blocked, paused, stalled or cleared.

- While the engine works, the service saves a copy when files changed or the engine's `HEAD` moved to another commit: every 15 seconds, and after a tool call that changed a file or made a commit. So a commit, an amended commit message, a rebase and a reset are saved by the next look, also when they change no file. A copy after a tool call comes no sooner than 15 seconds after the last one. A look that finds no changed file and `HEAD` on the commit of the last copy stores nothing.
- The 15 seconds are the default of a timer that you can lengthen. `ham config set run.copy_every_seconds 120` sets two minutes for your next runs; the key takes 15 to 3,600. `run.copy_every_minutes` (1 to 60) sets the same timer in whole minutes and stays for a config written before the seconds key; set one of the two, because `ham` refuses a config that sets both. A longer timer suits a repository whose copies are large, because each copy is stored in the stage's bucket. The copy after a tool call and the copy when the engine stops do not follow the key, and no value switches the copies off. Every session of a run uses the interval the run started with. A run that `ham resume` or `/retry` starts keeps the interval of the run it comes from, because it is started with that run's request. A follow-up with `ham continue` reads the key as it is now. A stage of an older release takes no interval under one minute, and a stage older than that does not know the key at all; either refuses a run that carries an interval it does not take. `ham` then says `this stage predates copy intervals under one minute` or `this stage predates the copy interval of a run` and names the ways out: update the stage, or run `ham config unset` for the key. A key set to the default, 15 seconds, sends nothing, so such a run starts on any stage, with that stage's own timer. While `run.copy_every_minutes` sets the timer, `ham config show` and the Settings screen show the interval in seconds on the row of `run.copy_every_seconds`, with the name of the minutes key beside it.
- When the engine stops, the service saves the end state before it checks or delivers anything. A delivery that is refused does not remove this copy. This copy has two minutes: one that takes longer is given up, so that it never holds back the delivery. The service tries it once more after the session's own bundle is stored. A copy of the end that is still not stored is named at the end of the run. If that run then ends blocked, `ham pull <runId> --snapshot` downloads the last copy made while the engine worked, and the final work is in the stage's bucket only: the two commands after this list download it.
- When the worker of a session receives a termination signal (SIGTERM or SIGINT) while the engine works, it looks at the work at once, before it does anything else, and saves a copy when a file or the engine's `HEAD` changed since the last copy. When neither changed, the last copy already holds the work and nothing new is stored. If another copy is being made at that moment, that one is finished first, within its own limits, and a new one follows it, so the last copy holds the files and the commits as they were when the signal came. If that copy cannot be saved, the worker tries again every 5 seconds for as long as the session's machine lives. Do not count on this copy when a session is stopped from outside or dies: the files of a stopped session stop answering before the signal arrives, so that copy saves nothing, and the session then leaves the copies of the timer and of the tool calls. What such a session wrote after its last copy can still be on its own storage, which the service reads back before the next session starts (the block after this list), but files of the last seconds before the end can be missing there: in 20 measured sessions whose worker ended without the stop call, the storage read back lacked closed files in 12 of them, 155 files in all, each written and closed 0.4 to 12.0 seconds before the end.
- Work is lost only when a session dies while the engine works, or when the copy of the end cannot be stored and the run delivers nothing or delivers without a file that the end commit left out because the secret scan flags it. The most that can be lost then is about 15 seconds of file changes (the interval of `run.copy_every_seconds` or `run.copy_every_minutes` when one of them is set) plus the time one copy takes, or more for a repository whose copies take long or while the run says that a copy is late or could not be saved. With `run.copy_every_seconds` or `run.copy_every_minutes` set, read the 15 seconds as the interval you chose. A copy every 15 seconds does not save every write: what a session wrote after its last stored copy is in no saved copy when the session is stopped or dies. The read of the session's storage, in the block after this list, can still hold it. The time one copy takes to make and store is about a second for a small repository, and longer for a repository whose copies take long (the last point below). While the run says that a copy is late or could not be saved, every change since the time on the `Saved` line can be lost, until a new copy is stored. A session's first copy can come at the end of its first tool call; under the default timer the copies after it come from the timer alone. Under a longer timer a tool call that ends brings the next copy forward, so while the engine runs one long command, the copies come from the timer alone. A session that dies before its first copy leaves none.
- No copy is waited for without a limit. While a copy reads the work tree, the service asks the tree's file system every 20 seconds whether it still answers, and gives the copy up when it gets no answer within 5 seconds. Reading the work tree for one copy is given up after five minutes, or after ten times as long as it took for the last stored copy when that is longer; a copy that was given up for this reason has twice the time at its next try, and never more than one hour. Storing a copy is given up after 30 seconds and one second more for each 1,048,576 bytes of it. Within that time, a request to the bucket that does not move for 30 seconds is given up and sent again. A copy that was given up is made again at a later look, and the run is told (the sentences are below this list).
- A copy and the repository the run started from together hold what a delivery would hold: every file that git does not ignore. Ignored files and empty folders are not in a copy. A copy holds each file as it stood when the copy was made, so a file can be in the middle of an edit: a run that delivers a copy, as after a lost session, names the files of the copy that differ from the engine's last commit on its card and in `EVIDENCE.md`. If the repository's `.git` folder is removed or replaced, later copies hold the whole tree without its history.
- The latest copy of a run is kept until the stage is removed. Each new copy replaces the one before it, and a replaced copy is kept for 30 days.
- A copy is not checked by the harness. It can hold a file that a delivery check refused, such as a detected secret. Only you, the run's owner, can download it.
- A change the run held back from a delivery to a repository is kept under `.ham/held-back/` in the work tree (see "Changes a run holds back"), so the copy, the delivered branch and the zip hold it like any other file, and `EVIDENCE.md` and the pull request description list it. A check never discards it.
- A copy holds the files as the work tree held them. A copy made while the session's storage refused writes can hold files that a command left empty (see “When the session's storage refuses writes”).
- A copy leaves out what the end commit leaves out: untracked files that an ignore rule matches, among them installed packages under `node_modules/` and the top-level `build` folder, which the harness lists in the repository's local exclude list (see `run.exclude_target_dir`). A project that downloads a copy installs its packages again. A file a commit tracks is in every copy made on that commit or a later one.
- When a run said that its session's storage refused a write, `ham pull <runId> --before-refusal <notice id>` downloads the last copy saved before ham first saw it. That copy is kept for 30 days after a newer copy replaced it. The copy a later session started from, which an earlier session saved, stays while the stage exists. If a newer copy of that earlier session replaces it, it is kept for 30 days after that. The notice and the card of the run print the command.
- A copy that cannot be saved is said at once: “A copy of the work could not be saved; ham keeps trying.” The run's `EVIDENCE.md` says it as well, in the section “What the harness did”: how many copies of the session could not be saved, when the first and the last of them failed, why the last one failed (the disk had no space left, the disk was read-only, the copy was not confirmed within its time, or it could not be made or stored) and how many copies were stored. A copy that failed is never counted as stored.
- While a copy is late or could not be saved, the bound above does not hold. A session that dies then can lose every file change since the last stored copy, however old that copy is. The run screen's title and the first line of its status block show `copy late, last saved <time>` (`copy late, no copy saved yet` when the run has saved none) for as long as no copy has been stored since the notice. The Runs screen's row of the run you watched last says `copy late` too, while the screen's last read of that run is fresh. A stored copy, the service's word that the session was lost, a new session or the end of the run takes the words away. `ham watch --json` carries the same state as `copyLate`: `since` (the time of the newest such notice) and `lastSaved` (when the last copy was stored, or `null`). Without the state, `copyLate` is `null`. The notice that the session was asked to end is no late copy and sets neither.
- Clearing a run does not delete its copies.
- A copy holds what the run changed since it started. A run that changes much has larger copies, and larger copies come less often. The repository the run started from supplies the rest, and `ham pull <runId> --snapshot` downloads both. Once a copy is larger than 8,388,608 bytes, copies follow the timer only, not each tool call. The service also leaves more time between copies when git takes long to make one, so that making copies takes at most a tenth of the session's time. The time an upload takes is not counted, and the extra wait is never longer than five minutes, also when you lengthened the timer. A copy that could not be saved is tried again 15 seconds later, or later when making it took long, also under a longer timer.

**When a session is stopped or lost, its storage is read back.** A session keeps its work tree on storage of its own, and that storage outlives the session's machine. Before the next session starts, the service reads that storage back into one copy.

- The next session starts from the files read back only when the service's checks leave no doubt that they are the newest work: the storage's own record of the last saved copy names exactly that copy; no file of the saved copy holds more than the storage did; no file that the saved copy added is missing on the storage; no file of the storage is an earlier version than the saved copy's; the files did not change while they were read; and no newer copy was saved meanwhile. On any doubt the next session starts from the last saved copy. The service never mixes the two.
- What the read adds was measured for sessions that were stopped from outside. The storage held every file that was written and closed up to about one second before the stop, where the last saved copy was 4 to 11 seconds old. A file that was held open without a sync lacked up to 32.0 seconds of its last lines. A compute that is lost without a stop call was not measured: for it, count on the saved copies alone.
- The run says which copy the next session started from. When the files read back were not used, it says why and names the command that downloads them: `ham pull <runId> --read-back <n>`, where `<n>` is the number of the session whose storage was read. That command downloads the files read back from that session whether the run went on from them or not, as `<runId>-read-back-<n>.bundle`, and its text makes no claim that they are newer than the saved copy. `ham pull <runId> --snapshot` follows the copy the run goes on from: it downloads the files read back while they are the run's newest copy, and the copy a later session saved once there is one.
- The read has 120 seconds. A read that fails or takes longer is a read that was missed: the run goes on from the last saved copy, and the read never fails a run.
- The worker that reads the storage also says how full it is, by the disk rule of a session: a walk of the files, which writes nothing. When the files are at or above 90 percent of the workspace stop mark, no new session starts after the lost one, because a new session would clone the same repository and restore the same files into a storage of the same size. The run then ends as after the third lost session in a row, and its notice says how full the storage was. A follow-up run on `--compute instances`, where the stage has such machines, keeps the workspace folder on the machine's own disk: `ham continue <runId> --compute instances` starts one, and `ham resume` keeps the run's compute. A read that was missed, a worker that gives no number and a stage that switched the workspace check off leave the restart as it was.
- A session that cannot start from the files read back costs one start. The session after it starts from the saved copy, and the failed start is not counted among the lost sessions in a row. This holds also when that session's storage was read back nearly full. When the service cannot tell whether such a session started, it counts the session as lost and goes on from the files read back.
- A run that went on from the files read back and then ends `blocked` names them in its reason: "The run's newest copy is what the service read back from the storage of session <n> after that session ended. Download it with `ham pull <runId> --read-back <n>`."
- The worker of a session that is being ended tells the service, so the next session starts about two minutes after a stop from outside. The service decides 75 seconds after that word, so that a copy the stopped session was still saving is not missed. When the word does not arrive, the session is called lost after 600 seconds without a heartbeat, and the read follows.
- `run.recover_after_stop = false` switches both off for your next runs: the service makes no read and does not act on that word, calls a stopped session lost after 600 seconds and starts the next session from the last saved copy. A session on Instances compute gets no read and no early end either: its machine keeps no storage after the session ends.
- A copy read back is a worker-made bundle like every saved copy: the harness does not check its content, and only you, the run's owner, can download it.

The final work of a run whose copy of the end could not be stored is the bundle of its last session, in the stage's bucket. Session `<n>` is 1 for a run that never renewed its session. The bundle names no `HEAD`, so the clone names the branch, `harness/<runId>/direct`. An operator of the stage downloads it with the AWS CLI profile of the stage's account and clones it:

```bash
aws s3 cp s3://hamh-direct-harness-<account id>/runs/<runId>/agents/direct/turns/<n>/bundle ./bundle
git clone -b harness/<runId>/direct ./bundle ./inspect
```

The run screen shows a `Saved` line in the status block: the time of the last copy and how long ago, or `when Cline stopped` for the copy of the end. A run of another engine names that engine. If a copy cannot be saved, the run says so once: "A copy of the work could not be saved; ham keeps trying." When a copy has taken 20 seconds and is not stored yet, the run says which part is slow: "A copy of the work is taking long: reading the work tree has not ended. ham keeps trying." or "A copy of the work is taking long: storing it has not ended. ham keeps trying." If that copy is then given up, the run says that it could not be saved. For a repository whose copies always take long, the run says so only when a copy takes three times as long as the last stored copy. The run says a copy is taking long once, and again after a copy is stored or after a look finds no change since the last copy. Reading the work tree for a copy is given up after five minutes, or ten times as long as reading it took for the last stored copy. The three times count the whole copy, storing included. So when the last stored copy took more than a third of those five minutes and reading the work tree was less than three tenths of it, as for a large copy on a slow upload, a copy that stops answering is given up before the run says it is taking long: then the run says only that the copy could not be saved. The worker's log line for a late copy states how long that copy had taken, the limit that applied, the 20 seconds and what the last stored copy took. The `Saved` line shows a new time once a copy is stored again. When only the copy of the end fails, it says: "The last copy of the work could not be saved." When ham saved a copy of the end before it waited for a refused write of the git settings and the copy with its own commit then fails, it says: "The last copy of the work, with the harness's commit, could not be saved. The copy saved just before it holds the same files without that commit." `ham pull <runId> --snapshot` downloads that earlier copy. When the worker received a termination signal and could not save a copy, the run says: "The session was asked to end, and a copy of the work could not be saved." That notice names the time of the request, which is the time `ham watch --json` gives as `endRequestedAt`; the notice itself is written only after the copy of the request has failed, so it comes later than the request. After that notice, `ham` adds what is true about your run's copies. When the service reads a stopped session's storage back for the run, `ham` also says: "The service reads the session's storage back; it uses those files only when its checks leave no doubt." With a saved copy, it says "The last saved copy is from before that request: <time>; ham pull <runId> --snapshot downloads it." With no saved copy, it says "No copy of the work had been saved before that request: a run saves a copy only after a file changed or the engine made a commit." If the run already says before that notice that a copy is late, could not be saved, or cannot be saved in this session, `ham` replaces that sentence with "No copy of the work has been saved in this run." On the run screen, you see this in the status block after "The session was asked to end at <time>." Without a terminal, `ham watch` prints it under the run's notice. The worker tries the copy again every few seconds while it still runs. When such a try stores a copy, the run screen's status block says "A copy of the work was saved after that request: <time>; ham pull <runId> --snapshot downloads it." `ham watch` prints its usual `saved:` line for that copy. A session that cannot save copies at all says: "Copies of the work cannot be saved in this session. The work is kept only if the run delivers it." In a long run that renewed its session, only the copy of the end of the last session is called the end; the copy of the end of an earlier session is shown like any other copy.

Without the run screen, a line says the same: a start command whose output goes through a pipe and `ham watch` without a terminal print `saved: a copy of the work at <time>; ham pull <runId> --snapshot downloads it`, for the first copy and then at most once a minute, however often copies are saved. The copy of the end is on the card, in its `Saved` line. The same two commands print each sentence the run says about a copy that is late or could not be saved, once. A command that starts later prints what the session in progress has said since the last stored copy. While a notice about a late copy, a copy that could not be saved, or a request to end stands, you see no `saved:` line for the copy from before that notice. Such a line would appear up to a minute later and read as a copy saved after the notice. The next stored copy gets its line. After a notice about a late copy, a copy that could not be saved, or a session that cannot save copies, the command prints once under the notice "The last saved copy is from before that notice: <time>; ham pull <runId> --snapshot downloads it." when the run has a saved copy. After a request to end, "The last saved copy is from before that request: <time>; ham pull <runId> --snapshot downloads it." takes its place. The `--json` view of `ham watch` carries the newest copy as `savedCopy`: `at` (when the copy began: the last whole second before ham began to read the files for it, a few seconds before the copy was stored), `count`, `headSha`, `session` and `final`, which is true for the copy of the end. A run that saved no copy has no such member. The `--json` view of `ham watch` carries in `copyNotices` what the session in progress has said about its copies since the newest stored copy. A notice belongs to its session: when a later session starts, or the service says the session was lost, the list empties, even when no copy was stored in between. Each entry has `at` for the notice time. Each entry has `text` for the run's sentence. Each entry has `endRequest`, which is `true` for the notice that the session was asked to end. A view without such notices has no `copyNotices` member. The `--json` view of `ham watch` also has a list named `diskNotices` for what the run said about the disks of its session: each entry has `at` for the notice time, `reason` for the kind of notice and `text` for the worker's sentence. The reason is `disk_low` when the workspace folder is nearly full or the root volume is running low, `disk_note` for the two lines about a large workspace folder, and `no_space_named` when a failed command named no space left on device while ham's own test write after it worked (see “When the session's storage refuses writes”). A run that said no such notice has no `diskNotices` member. The `--json` view of `ham watch` has a list named `engineStops` for each time Cline's own guard ended its prompt: each entry has `at` for the time, `hint` for the guard (`loop-guard` when Cline repeated the same tool call, `wait-repeated` for a wait on a command that ran long, `mistake-limit` after too many failed tool calls, `unexplained` when no cause was found) and `text` for the sentence the run screen shows, such as "The engine stopped its own prompt (repeated the same tool call): try 1 of 1 follows in 5 s." Line mode prints that sentence once for each stop. A run whose engine stopped no prompt itself has no `engineStops` member. The `--json` view of `ham watch` has a list named `storageNotices` for what the run said about its session's storage refusing a write: each entry has `at` for the notice time, `id` for the notice's id, `session` for the session of the notice, `stretch` for the number of the notice within that session and `text` for the first line of the notice. An entry whose notice names the last copy saved before has `copyBefore` with that copy's `session`, `count` and `at`, which is when that copy began, as in `savedCopy`, and `ham pull <runId> --before-refusal <id>` downloads that copy. That copy is the newest copy the session had stored before ham's first refused write in that session, or, when it had stored none, the copy it started from; a copy stored later is never named. The `session` of `copyBefore` is the session that saved the copy: for the copy the session started from, that is an earlier session than the one whose storage refused the write. The list holds the newest 16 notices. A run that said no such notice has no `storageNotices` member.

### Pull the work in progress

During a run, the service saves snapshots of the work tree: every 15 seconds by default when files changed, and once more when the engine stops. A snapshot after a tool call that changed a file or made a commit comes no sooner than 15 seconds after the last one. A session's first snapshot can come at the end of its first tool call; after it, under the default timer, the snapshots keep the 15-second timer, and a tool call brings the next snapshot forward only when you lengthened the timer. A commit that changes no file moves the engine's `HEAD`, and the next look saves it too. A snapshot is a git bundle. A new session saves its first copy when a file changes. A commit by the engine counts as a change. The copy it started from is saved already.

You download the newest snapshot with `ham pull <runId> --snapshot`, while the run works and after it ended. In the run's message box, `/pull --snapshot` does the same. The message-box command writes locally. It runs at once.

You get `<runId>-snapshot-<n>.bundle` in the download directory. `n` is the number of the copy within the run: a run that continued in a new session goes on counting. A session that the service started a second time on the same machine goes on counting too, so one number names one copy. Without a number, the name uses the commit's first 12 characters. A run whose worker is older than this count numbers the copies of each session from 1. When a file of that name already holds another copy, the new file is named `<runId>-snapshot-<n>-<first 12 characters of the commit>.bundle`, and the first file stays as it is.

The download arrives in ranged pieces. Checks compare its size against the size named by the service. They also check the commit named by the service. The file gets its final name after the checks pass. A failed check leaves no file. The presigned link is never printed.

The output names the file, commit, base, size, and run's status. You also get this command to look at the bundle:

```text
git clone -b snapshot <file> <dir>
```

A copy usually comes as two files. Nothing you type changes. A copy holds what the run changed since it started, and not the repository's history, so it needs the repository the run started from. `ham` downloads that repository too, as `<runId>-base.bundle` in the download directory, with the same checks; a file of that name is replaced. The output names it on a `Needs` line, gives both sizes, and prints this line in place of the one above. `ham` runs no git itself:

```text
git clone <base file> <dir> && git -C <dir> fetch <copy file> snapshot && git -C <dir> checkout -B ham-snapshot FETCH_HEAD
```

The line puts the copy on a branch of its own, `ham-snapshot`, so it works whatever the branches of your repository are called. A file path with a blank or another character that a shell reads in its own way is printed in single quotes, here and in the clone line above. The line names both files by their whole paths, also when the download directory is set as a relative path, because its second command changes to `<dir>` before it reads the copy.

A copy that holds the whole tree or the whole history comes as one file, with the clone line above. That is a copy made after the repository's `.git` folder was removed or replaced, and a copy that a worker of an earlier release saved.

A `ham` from before copies came as two files takes one file. The stage tells it to update, and it prints: `HTTP 409: this copy of the work needs a newer ham to download; the work is saved; run ham update and ask again (snapshot-needs-update)`. The work stays saved. Run `ham update` and ask again.

If the repository the run started from cannot be downloaded or checked, the copy stays in the download directory and the command ends with exit code 1 and this sentence: "the copy is at <path>; the repository the run started from could not be downloaded (<reason>); run the command again".

A stage whose download route is older than its worker sends such a copy without the second file. So does a stage whose bucket no longer holds the repository the run started from. `ham` keeps the copy and prints a `Note` in place of the look line: the copy holds what the run changed and needs the repository the run started from, which the stage did not send. The note names this section. That repository is the bundle the run started from, in the stage's bucket. An operator of the stage downloads it with the AWS CLI profile of the stage's account, and three git commands put the two files together (give the copy's file by its full path):

```bash
aws s3 cp s3://hamh-direct-harness-<account id>/runs/<runId>/input/repo.bundle ./base.bundle
git clone ./base.bundle ./inspect
git -C ./inspect fetch <copy file> snapshot
git -C ./inspect checkout -B ham-snapshot FETCH_HEAD
```

The output ends with this warning:

> "A worker snapshot, not checked by the harness: treat its contents as untrusted code and data."

The output says what the copy is. `Saved     the work as Cline left it (saved when Cline stopped)` is the copy the service saved when the engine stopped. `Saved     while the run worked: changes after <time> are not in it` is a copy from before the end. The time is the last whole second before the service began to read the files for that copy: every change made up to that second is in the copy, and a later one may be missing. A `Note` line says what the run delivered: a run that delivered a zip names `ham pull <runId>`, and for a blocked or cleared run the copy is its work.

The snapshot record can lag behind the bundle. When this happens, the output says so. It shows the bundle's own commit.

With `--json`, you get one object containing `runId` and `snapshot`. The `snapshot` object contains these keys:

- `path`
- `headSha`
- `baseSha`, when known
- `takenAt`
- `count`, when known
- `sizeBytes`
- `runStatus`
- `recordStale`
- `finalCopy`
- `note`
- `base`, with `path` and `sizeBytes`, when the copy came with the repository the run started from
- `needsBase`, when the copy needs that repository and the stage did not send it

You cannot use `--snapshot` and `--artifact` together. This causes a usage error with exit code 2.

### Pull the files read back from a stopped session

When a session of a run is stopped from outside or stops answering, the service reads that session's own storage back into one copy (see "Your work is kept"). `ham pull <runId> --read-back <n>` downloads the copy read back from session `<n>`, whether the run went on from it or not. In the run's message box, `/pull --read-back <n>` does the same. The notice of the lost session names the command with the session's number when the files were read back and not used.

You get `<runId>-read-back-<n>.bundle` in the download directory, with the checks of a snapshot download. When a file of that name already holds another copy, the new file is named `<runId>-read-back-<n>-<first 12 characters of the commit>.bundle`, and the first file stays as it is.

The output starts `pulled the files read back from session <n> of run <runId>` and carries this note: "This copy is what the service read back from the storage of session <n> after that session ended. The run may not have gone on from it: the service uses files it read back only when its checks leave no doubt." It gives the same `git clone -b snapshot <file> <dir>` line and the same warning as a snapshot. With `--json`, the `snapshot` object also holds `readBackSession`.

`--read-back` stands alone. With `--snapshot` or `--artifact`, or with a value that is no session number from 1 to 256, it is a usage error with exit code 2. A session whose storage was not read back returns exit code 1 and prints `ham: ` and this sentence, with no status and no code:

> "no files were read back from the storage of session <n> of this run"

A stage that predates the option answers with its newest saved copy; `ham` refuses that answer and writes nothing.

`ham pull <runId> --snapshot` follows the copy the run goes on from. While that is the files read back from session `<n>` (the service chose them, and no later session has saved a copy), it downloads them as `<runId>-read-back-<n>.bundle` and adds this note: "This copy is what the service read back from the storage of session <n> after that session ended. It is newer than the last copy saved while the run worked."

A run without a saved copy returns exit code 1. For a run that works, the service gives this sentence:

> "no copy of this run's work is saved yet; ask again when the run has changed a file or made a commit"

For a run that ended, it gives this one:

> "no copy of this run's work was saved"

### Pull the copy from before a storage refusal

When a run says that its session's storage refused a write, its notice names the last copy that session had saved before ham first saw it (see “When the session's storage refuses writes”). When ham first sees the refusal at the small write it makes on the session's storage after a saved copy, the notice names the copy before that one, the newest whose own save was whole before the refusal; the newest copy is stored too, and `ham pull <runId> --snapshot` downloads it. The newest copy can hold files that a command left empty during the refusal, while the copy the notice names lacks changes made after its time. For a later session that had saved no copy of its own before ham first saw a refusal, the notices name the copy the session started from instead, which an earlier session saved. `ham pull <runId> --before-refusal <notice id>` downloads that copy. The id is the one the notice and the `Storage` rows of the card print with the command. In the run's message box, `/pull --before-refusal <notice id>` does the same.

You get `<runId>-before-refusal-<notice id>.bundle` in the download directory, with the checks of a snapshot download. A copy that holds what the run changed comes with the repository the run started from, as `<runId>-base.bundle`, like the newest copy does.

The output starts `pulled the copy from before a storage refusal of run <runId>`. Its `Saved` line names the copy's number and time and says “the last copy saved before ham first saw the session's storage refuse a write”. Its note says: “Changes after that time are not in it. A refusal that ham did not see can have emptied files in it too.” It gives the same `Look` line and the same warning as a snapshot. Its other lines are a snapshot's `File`, `Needs`, `Commit`, `Size` and `Run`. It has no `Base` line: the notice names the copy by its commit, and the service's answer for this copy holds no base. `ham pull <runId> --snapshot` names the base (see “Pull the work in progress”). With `--json`, the `snapshot` object holds the keys of a snapshot without `baseSha`, and also `beforeRefusal`, the id of the notice.

A copy that the notice's own session saved is a replaced copy: the stage keeps it for 30 days after a newer copy replaced it. The copy a session started from stays while the stage exists. If a newer copy of the earlier session that saved it replaces it, the stage keeps it for 30 days after that. After that the command returns exit code 1 with this sentence:

> "that copy cannot be read; a replaced copy is kept for 30 days; ham pull <runId> --snapshot downloads the newest copy"

An id that names no notice of a storage refusal of the run returns exit code 1 with “this run has no notice of a storage refusal with that id”, and a notice of a session that had saved no copy before with “that notice names no copy; ham pull <runId> --snapshot downloads the newest copy”.

`--before-refusal` stands alone. With `--snapshot`, `--artifact` or `--read-back`, or with a value that is no id of a notice, it is a usage error with exit code 2:

> "ham pull takes --before-refusal <notice id> alone, as the run's notice printed it"

A stage that predates the option answers with its newest saved copy; `ham` refuses that answer, writes nothing and says: “this stage predates copies from before a storage refusal; ham pull <runId> --snapshot downloads the newest copy”.

### List the files a newer copy has emptied

While the session's storage refuses writes, a command can leave a file empty (see “When the session's storage refuses writes”). To find such files, download two copies of the run's work and compare them on your machine:

```bash
ham emptied <older copy> <newer copy> [--base <file>]
```

Give the older copy first: for example the copy that `ham pull <runId> --before-refusal <notice id>` downloads, then the newest copy that `ham pull <runId> --snapshot` downloads. Any two copies that `ham pull` downloaded work, also files read back with `--read-back`. The command lists each file that is empty in the newer copy and was not empty in the older one, or was not in it:

```text
2 files are empty in the newer copy and were not in the older one:
  calc.py (32 bytes in the older copy)
  tests/test_calc.py (not in the older copy)
Older     <older copy> (commit <first 12 of the commit>)
Newer     <newer copy> (commit <first 12 of the commit>)
Note      A command may have left these files empty while the session's storage refused writes, or the run emptied them on purpose. The older copy holds what they held before.
```

A file that is empty in both copies is not listed, and neither is a file with content in the newer copy, even a shorter one. When nothing is listed, the first line says “No file is empty in the newer copy that was not empty in the older one.” The exit code is 0 in both cases. With `--json`, the output is one object with `older`, `newer`, `olderCommit`, `newerCommit` and `emptied`, a list of objects with `path` and `olderBytes` (`null` for a file the older copy did not have).

A copy that holds what the run changed needs the repository the run started from. `ham pull` keeps it beside the copy as `<runId>-base.bundle`, and `ham emptied` reads that file. `--base <file>` names it when it is somewhere else. When it is in neither place, the command ends with exit code 1 and says so.

The command needs git. It reads the two files and the base in a temporary folder of its own, with your git configuration shut out, and removes that folder at the end. It changes no file you give it, sends nothing and asks no stage, so it works without a network and after the stage is gone. In the run's message box, `/emptied <older copy> <newer copy>` does the same.

### What is in the zip

Everything sits under one folder: `<repo>-<runId>-<sha7>/`.

| Path | Contents |
| --- | --- |
| `src/` | Final source tree, exactly as committed |
| `repo.bundle` | Full git history of branch `harness/<runId>` |
| `EVIDENCE.md` | Run details, prompt, Cline's last message and Cline's earlier messages |
| `evidence/` | Evidence files, including `evidence/direct.json` |
| `LINKS.json` | Only when `src/` holds symbolic links: the path of each link and its exact target, sorted by path |
| `RISK.md` | The advisory risk report of the change, unless the base commit's policy switches it off (see [The risk report](#the-risk-report)) |
| `evidence/risk.json` | The same report as data |
| `evidence/risk-model.json` | The utility model's bounded scores and evidence, when the stage made the call (see [The model part of the risk report](#the-model-part-of-the-risk-report)) |
| `MANIFEST.sha256` | File checksums of every other file except the symbolic links of `src/` |

The evidence zip, `<repo>-<runId>-<sha7>-evidence.zip`, holds `EVIDENCE.md`, `evidence/`, `RISK.md` and `MANIFEST.sha256`, and no source. Its own `EVIDENCE.md` lists what that zip holds and says that `src/` and `repo.bundle` are in the source zip, `<repo>-<runId>-<sha7>.zip`. In both files the `evidence/` line names the run summary only when the run has one.

When the run wrote a DOX docs tree, `src/` holds it: the root `AGENTS.md`, the child docs and `THIRD-PARTY-NOTICES.md`. See [DOX docs in every project](#dox-docs-in-every-project).

The commits in `repo.bundle` carry two identities. The engine's commits, and the commit the harness makes at the end for what the engine left uncommitted, have the author name “ham agent” and the address `agent@harness.invalid`: the harness writes that identity into the checkout's git settings before the engine starts, and into the engine's home as its global identity (`~/.gitconfig`, made only when the home has none; the same file names the run's safe folders for git), so `git config --global user.name` in the engine's shell answers “ham agent”. The commands of the clean-checkout test report get the same global git identity in a home of their own, so a test that creates a repository and commits without setting its own identity commits as “ham agent” there too. No author or committer variable is set, so a repository with its own `user.name`, such as a test fixture, commits under its own identity. The DOX starter, the commit that takes an earlier request's records out of a follow-up's work tree, and the copies of the work tree that a delivery from a saved copy carries (`harness: snapshot <n>` and `harness: read back <n>`) have the author name “ham harness” and the address `harness@harness.invalid`. The default rules ask the engine to keep the identity the harness set and to set no other for the repository's commits (the row `Commit identity` under [What the default rules ask for](#what-the-default-rules-ask-for)); a git command of the engine that still names another identity, such as `git -c user.name=...`, `git config user.name ...` or the `GIT_AUTHOR_NAME` variable, commits under that identity, and the harness does not change the commits the engine made. A command that copies the author of the newest commit (`git log -1 --format=%an`) takes “ham harness” while that commit is the DOX starter.

When the stage had the tool layer on, `evidence/direct.json` holds the `tools` block of the run summary. See [Tools the harness gives Cline](#tools-the-harness-gives-cline).

The `EVIDENCE.md` table has one row each for the run id, repository, base, head, pull request, outcome label, detail, Cline's stop reason, model, Cline version, the backend version when the run started, rules (name and the first 12 characters of each sha256), wall time and tokens.
The backend version is the one `ham` shows as `backend vN.NN`, as the stage reported it when it created the run; `evidence/direct.json` holds it as `backendVersion`. A stage updated while the run worked delivers it with its later version, and a run created by an older stage has no such row.

After Cline's last message, the section `Cline's earlier messages` quotes the messages Cline wrote before it, oldest first, so a last message that points back ("the table in my previous message", "as listed above") can be checked in the zip. The service reads them from the run's stored conversation when it plans the delivery, and `evidence/direct.json` keeps them as `earlierMessages`. The section leaves out the last message and the message before the review round, which have their own sections. It holds the newest messages that fit in 200,000 characters together and in 256 KiB of JSON text in `evidence/direct.json` (many short messages reach the second bound first); when older messages did not fit, or part of the stored conversation could not be read, one line says so and that the chat `ham watch <runId>` opens holds the whole conversation. Cline's session can write that stored record, so treat the quotes as Cline's own words. A run whose worker stored no conversation, or whose conversation holds no message before the last, has no such section. The section names the engine that ran, for example `OpenCode's earlier messages`.

The tokens row adds up four kinds of token and shows each one by name, then the total:

```text
| Tokens | total 316198 = input 22 (not cached) + output 5718 + cache read 273073 + cache write 37385 |
```

`input` counts only the tokens the model read without a cache. `cache read` counts tokens it read from the prompt cache, and `cache write` counts tokens it stored there. `output` counts the tokens it wrote. The total is the sum of the four, the same figure the run card shows on its Tokens line. A run for which the stage reported no usage has no tokens row.

It also states whether delivery used the final bundle, the last snapshot, or the files the service read back from the session's storage after the session ended (`files read back`); the pull request says the same. When the session summary counts its changed files from a commit other than Base, a `Measured from` row under Base names that commit: the DOX starter of a first request, or the commit of a follow-up that took the earlier request's records out. The session summary (`evidence/direct.json`, member `summary`) then names Base as `git.runBaseSha` beside `git.baseSha`. The table is followed by the objective, meaning your prompt, up to about its first 256 KiB. A longer prompt is cut: a last quoted line says how many of its characters the quote holds, and that the chat that `ham watch <runId>` opens in a terminal starts with the whole prompt. Cline's last message comes next. When the run has a test report, the section `Clean-checkout test report` follows (see below).

When the goal loop ran, the section `Goal-loop rounds` lists each round the loop's log holds: the engine process, the round's number, when it started and ended by the engine's clock, the engine's word for its end, its model calls, and how many files of the work changed between the end of the round before and the end of this one (the lifecycle records left out), as the worker counted them when it read the round's end. A round reads `not measured` when the worker could not count it, for one when two rounds ended between two of its looks. It includes the rounds Cline's goal plugin started by itself after a prompt ended, which no other record of the run lists. The run summary in `evidence/direct.json` keeps the same list as `goalRounds`; past 96 rounds it keeps the first and the last ones and says how many it left out.
The rounds log names no model, so the section `Models of the goal-loop rounds` follows the table: for each round, the model the run was on when the round started and the switches of route or model during it, read from the summary's model and its switches.

When the run summary lists tries of a prompt (`attempts`), the section `Tries of the prompt` lists each one: its number, its kind (`prompt`, `resume`, `instruction` or `fresh_session`), when it started and ended by the worker's clock, the model it ran on, its result and a failed try's detail. An `instruction` is a later prompt of the harness or a message of yours, and its try ends when the engine answers it; the rounds the goal loop ran after it are in the table of the goal-loop rounds. A try whose record names no model shows the model the run was on when it started.

The file also includes this line when the run has no test report:

```text
The harness hosted the session, committed what Cline left in the tree, scanned the commits for secrets and packaged this zip. It ran no test and made no judgment on the work.
```

The words `committed what Cline left in the tree` stand there only when the run summary in `evidence/direct.json` says that the end of the session made a commit (`git.committedByHarness` is `true`). When the summary says it made none, the line says `made no commit at the end of the session` in their place. When the zip holds no run summary, as after a lost session, or the harness could not read `evidence/direct.json`, the line names no commit.

The end commit (`harness: turn <n>`) stages the whole work tree with `git add -A`, so it takes in every file Cline left untracked and every edit it did not commit, on top of Cline's last commit (issue 1259). `EVIDENCE.md` then names what that commit took in, in the section `What the end commit took in` after `What the harness did` and its paragraphs: how many files are new, changed and removed, the paths (at most 20, then `and <k> more`), the commit below it, and that these changes came after Cline's last commit. The section is there only when the run summary says the end of the session made a commit and names the delivered head as the head it left (`git.headSha`), for a delivery of the final bundle. In every other case the file reads as before. The pull request description ends with the same section when the delivered head is such a commit; it says "the engine" in place of Cline's name, and it is left out when it would make the description longer than CodeCommit allows. The run's status and its outcome label do not change because of it.

To keep a file untracked on purpose, such as a generated report, list it in the repository's `.gitignore`: `git add -A` leaves ignored files out, so the end commit does not take it in.
The harness lists `target/`, `node_modules/` and, when the commit the session starts on has no file in the top-level `build` folder, `/build/` in the repository's local exclude list, so the end commit leaves untracked build and install output out even without a `.gitignore` (see `run.exclude_target_dir`).

To check the files, unpack the zip, change into its top folder and run the command below. Every line passes, also when `src/` holds symbolic links: an unzip program makes each link a link, which `sha256sum` would read through, so the manifest has no line for a link. `LINKS.json` lists each link with its target, and the manifest has a line for `LINKS.json`.

```bash
sha256sum -c MANIFEST.sha256
```

The same inputs give the same zip bytes.

### The test report

When the harness can find your project's test commands, the zip also holds `evidence/test-report.json`. After Cline ends, the worker clones the delivered head into a fresh directory and runs the repository's own test commands there, as the unprivileged user, with the session's own network limits. It looks for the commands in this order and uses the first source that has one: the test command file sent with the run (`--test-command <file>`, in the same form; see "Options for one run"); the project's `.ham/test-command` (one command per line, `#` comments, `setup: <command>` for an install line); the test scripts of the repository that the log or the card ran (for example `bash <script>`), run as `bash <script>` from the root in the order unit, integration, end to end, where a script named `test-all` stands for the others and a prefix that names a program or tool folder a clean checkout does not have (`PYTHON=.venv/bin/python`) is left off; the last whole-suite test runs Cline logged in the lifecycle log `LOG.md` (in `.ham/lifecycle`, or the `lifecycle` folder `.ham/records` names; with `off` there is none), without the rows the log already held at the commit the run started from (for a follow-up, the commit that took the earlier run's records out), which belong to an earlier run, and without a pytest row whose word stands for another command, such as `pytest same`; the numbered checks in the goal card `GOAL.md` in the same folder; the files at the root of the tree (a test script, pytest settings, the `package.json` test script, `go.mod`, `Cargo.toml`, `pom.xml`, a Gradle wrapper); and a Python layout with no settings at all, test files named `test_*.py` or `*_test.py` at the root or in a `tests` or `test` folder. Such a layout gets `python3 -m pytest -q` when a file imports pytest or holds plain test functions, and `python3 -m unittest discover -v` when every file uses unittest (with `-s tests` when that folder has no `__init__.py`). When unittest files are in more than one place, such as the root and a `tests` folder with no `__init__.py`, the report runs one discovery for each place, as a command of its own. It uses `python3 -m pytest -q` instead when a unittest file is named `*_test.py`. It runs only commands it recognises as test runners. A logged command that names a test file, a single test or a name filter is not run as the suite. When a language has only such commands in the log, and the commands the report took from the log or the goal card hold no whole-suite command for that language, the report runs the command it finds for that language from the files at the root, after those commands: for a log with `python3 -m pytest tests/test_textstats.py -q` and `node --test`, it runs `node --test` and then `python3 -m pytest -q`. For logged pytest commands, the report also runs `python3 -m pytest -q` when Python test files named `test_*.py` or `*_test.py` sit in a folder below `tests` or `test`, or at a path a logged command names, as in `python3 -m pytest src/textstats/test_textstats.py -q`. This also holds when the log has no whole-suite command at all. A logged command that chains two suites, such as `python3 -m pytest -q && npm test`, counts as the whole-suite command of both languages, so nothing is added for either. A Python command of the report's own stands in place of a logged command only when it runs the file that command names. A `python3 -m unittest discover` that starts in `tests` does not run the file of `python3 -m unittest lib/test_new.py`; pytest with a `testpaths` setting does not run a file outside those folders. The report does not add a command that would run none of the logged files. EVIDENCE.md names the logged command on the line of the command that ran in its place: `` `python3 -m pytest -q`: exit 0, 6 passed, 0 failed; it ran in place of `python3 -m pytest tests/test_textstats.py -q` of the lifecycle log, which names a test file, a test or a filter. `` If the chosen command did not run because its install failed or it was stopped, its line says `it stands in place of`. The report leaves a logged command out, with nothing in its place, in four cases. When the report knows no test layout at the root, or the logged command works in another folder, such as `cd api && pytest tests/test_a.py`, the line in EVIDENCE.md ends with "the report found no command for the whole suite": `` `npx jest src/a.test.ts` of the lifecycle log was left out: it names a test file, a test or a filter, and the report found no command for the whole suite. `` When a file names Python packages that the report does not install, the line ends with "pyproject.toml names packages that the report does not install", with the name of the file in the tree. This holds with or without pytest settings in the tree. When no whole-suite command runs the named file, the line ends with "the report found no command for the whole suite that runs the file it names". When logged Python commands run tests in two projects, such as `pytest api/tests/test_models.py` and `cd worker && pytest tests/test_models.py`, the line ends with "the log runs these tests in more than one project folder, so the report added no command at the root". If the log recorded the last run of a left-out command as failed, the line ends with what the log recorded: `` `npx jest src/a.test.ts` of the lifecycle log was left out: it names a test file, a test or a filter, and the report found no command for the whole suite; the log recorded exit 1, 2 failed for it. `` Nothing is added beside a whole-suite command of the same language or a command that may run any suite, such as `make test`, a script or tox, or when the commands come from `.ham/test-command` or the repository's test scripts. Beside a runner of one language that the report has no layout for, such as `dotnet test`, `rspec` or `phpunit`, the other languages still get their command or their left-out line. The claim keeps its words and describes the commands that ran. When the report chose a command in place of logged commands or left some out, the `Tests` line gets a second sentence, such as `The report chose a whole-suite command in place of 1 command of the lifecycle log that names part of a suite; details are in EVIDENCE.md.` or `The report left out 1 command of the lifecycle log that names part of a suite; details are in EVIDENCE.md.` A command added behind the logged commands that is stopped at its time limit is listed as `NOT RUN: stopped at its time limit of <n> s`. The report does not read as timed out, and the `Tests` line starts with the commands that ran: `` The test commands that ran exited 0 in a clean checkout; the runner reported 2 passed, 0 failed. `python3 -m pytest -q` was stopped at its time limit of 2 s. `` Words after a logged command that read as a note, such as `pytest -q after the last edit`, are left out when the command is plain words; a command with shell syntax, such as `cd api && pytest -q at BASE worktree` or one with a pipe, runs as written. A run whose note starts with the base commit, such as `pytest -q (at BASE)`, is not run again; a note that only mentions it, such as `(green; was red at base)`, keeps its row. A whole-suite command whose last run the log recorded as failed is run again, with one exception. When the row of that run gives an exit code other than 0 or failed tests, and a later row ran the same suite and passed, the report does not run the failed command again: the later row is the log's last word on the suite. The same suite means the same test runner with the same words after it, options included. Only an option that selects no test is left out of the comparison, with its value: for pytest `-q`, `-v`, `-s`, `-x`, `-l`, `-r`, `-p no:cacheprovider` and the long options of `pytest --tb=short --color=no --maxfail=1 --durations=5`; for `go test` `-v`, `-cover`, `-failfast`, `-json`, `-count`, `-timeout`, `-p` and `-parallel`; for cargo `-q`, `-v`, `-j` and the long options of `cargo test --jobs=2 --color=never` and `cargo test -- --nocapture --show-output --test-threads=1`. An option that can fail a run whose tests pass without it stays in the comparison: `pytest -W error` and `pytest -n 4` are other suites than `pytest`, and so are `cargo test --locked`, `--offline` and `--frozen` than `cargo test`. A `NAME=value` in front counts as well, unless it only says where the code is or how the output looks, such as `PYTHONPATH`. `pytest -q` and `python3 -m pytest -q -p no:cacheprovider` are one suite. `pytest tests/unit -q`, `pytest -q -m slow`, `pytest -q --ignore=tests/integration`, `pytest -q --lf` and `SKIP_INTEGRATION=1 pytest -q` are other suites than `pytest -q`. `go test -short ./...` and `go test -race ./...` are other suites than `go test ./...`, `cargo test --lib` is another suite than `cargo test`, and `npm run test:e2e` and `npm test -- --grep=smoke` are other suites than `npm test`. So a later run that left tests out does not stand for the failed one. The later row must also count at least one passed test and at least as many tests as the failed run counted. When the failed run counted no test, the later command may hold no other option or prefix at all, because no count can show that it ran as much. For a log with the rows `pytest -q (plain, without python -m) | exit 2` and, later, `python3 -m pytest -q -p no:cacheprovider | exit 0 | pass 7 fail 0`, the report runs the second command, and the `Tests` line reads `repository tests pass in a clean checkout: 7 of 7. The report did not run again 1 failed command of the lifecycle log, because a later run of the same suite passed; details are in EVIDENCE.md.` `EVIDENCE.md` names the command in its list of what the report did: "`pytest -q` of the lifecycle log was not run again: the log recorded exit 2 for it, and a later run of the same suite passed as `python3 -m pytest -q -p no:cacheprovider`." In `evidence/test-report.json` the output of the first command of the report's plan, an install step when the plan starts with one, starts with one line for each command that was not run again: `` PLAN NOTE: not run again `pytest -q`; logged exit 2; passed later as `python3 -m pytest -q -p no:cacheprovider` `` A failed row that is the log's last word on its suite is run again. So is a failed command the shell has to read, such as `cd api && pytest -q`, and one that may run any suite, such as `make test`. A suite that fails in the clean checkout reads as failed. To have the report run a command whatever the log holds, name it in `.ham/test-command`. When pytest stops because a path that a logged command names is not in the clean checkout, the `Tests` line says that the command could not run as written, for example `` `pytest -q integration` could not run as written: the clean checkout has no file or directory `integration`. `` That command is not counted as a failure, and the claim does not appear.

The report installs the project's packages right before the first test command that needs them. A command that may use the Node packages without naming a Node tool, such as `make test` or a script, runs after the install; a command of another language, such as `go test ./...`, can stand ahead of it. Each install appears as a setup step in `evidence/test-report.json`. For a project with `package.json` and `package-lock.json`, the install step is `npm ci`. For a project with `package.json` and `pnpm-lock.yaml`, the install step is `pnpm install --frozen-lockfile`. With no lockfile, the step is `npm install`, but a command from the lifecycle log or the goal card gets this step only if `package.json` names a package and the project has no `yarn.lock` or bun lockfile. For a Python project with `requirements.txt`, the report installs its packages into its own virtual environment named `.ham-venv` in the checkout. The Python tests run with the Python of that environment. These install steps also apply to test commands from the lifecycle log or the goal card and to Python layouts with no settings. For the commands of the lifecycle log and the goal card only, a Python project with no `requirements.txt` whose `pyproject.toml` names the packages of its tests in an extra of `[project.optional-dependencies]` called `test`, `tests` or `testing` (the first of these it has) gets the same virtual environment with the packages of `[project] dependencies` and of that extra, for example `python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q pytest==9.1.1 mpmath==1.4.1`; the project itself is not built or installed, and a requirement that names the project with one of its extras is left out. That extra gets no step, and the commands run as the engine logged them, when every package is one the worker image's Python carries, when a requirement starts with `-`, holds `://` or a control character, when the report cannot read the file for sure, or when the step would be longer than 2,000 characters. The report installs nothing from `[dependency-groups]`, Poetry, a `Pipfile` or `setup.py`. `npm test` from the log runs after `npm ci`, and `python3 -m pytest -q` from the log is recorded and run as `.ham-venv/bin/python -m pytest -q`. No install step is added to commands that work in another folder, such as `cd web && npm test` or `npm test --prefix web`, commands in `.ham/test-command`, or the repository's own test scripts. A `setup: <command>` line in `.ham/test-command` names an install step. When an install fails, only the test commands that need it are skipped, and the other test commands still run. The `Tests` line names the install, for example: `` Setup `npm ci` exited 1 in a clean checkout, so `npm test` did not run; for the test commands that ran, the runner reported 12 passed, 0 failed. `` When a failed install stops every test command, the `Tests` line still names the command: `` Setup `npm install` exited 1 in a clean checkout, so `node --test` did not run. `` With more than one stopped command, the line names the first and counts the others, and EVIDENCE.md lists each command, within its 16 lines of steps. When a second install fails too, the `Tests` line names it with the command it stopped: `` Setup `npm install` exited 1 in a clean checkout, so `node --test` did not run; setup `python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q -r requirements.txt` failed too, so `.ham-venv/bin/python -m pytest -q` did not run. `` A command is counted with the install that stopped it. The skipped commands appear as `NOT RUN` in the report and count neither as passed nor as failed. A Python command from the lifecycle log or the goal card whose virtual environment could not be made runs as the engine logged it, with the system Python, and is reported as it ran: the `Tests` line names the install that failed, and a test that needs a package of `requirements.txt` can fail. A `setup:` line of `.ham/test-command` still stops every command after it, because the report cannot tell which command needs it. For Python test files with no pytest settings, the report does not run the tests when `pyproject.toml`, `Pipfile`, `setup.py`, `setup.cfg` or a requirements file besides `requirements.txt` names packages that it does not install. Pytest settings are the files and tables pytest reads its settings from: `pytest.toml`, `.pytest.toml`, `pytest.ini`, `.pytest.ini`, a `[tool.pytest]` or `[tool.pytest.ini_options]` table in `pyproject.toml`, a `[pytest]` section in `tox.ini` and a `[tool:pytest]` section in `setup.cfg`, as well as your own `conftest.py` at the root or a `requirements.txt` that names pytest. A file that names pytest only as a package, such as an extra of `pyproject.toml` or a `requirements-dev.txt`, holds no settings. Such a requirements file is a `.txt` file at the root whose name holds `requirements`, for example `requirements-dev.txt` or `test-requirements.txt`, or a `.txt` file in a `requirements` folder. The worker image's Python carries pytest and the packages pytest needs (iniconfig, packaging, pluggy and pygments), so a file that names only these names no package the report has to install: a tree whose files name pytest that way and no other package, such as the layout `uv add --dev pytest` writes, or whose `tox.ini` lists pytest and only these packages under `deps`, gets `python3 -m pytest -q`. The worker image's Python does not carry pytest-cov or coverage. In `pyproject.toml` the report reads the dependencies, the extras and the dependency groups (a group that includes another group names that group's packages), the dev dependencies of uv, PDM and Poetry, and the environments of Hatch; an extra that names the project itself, such as `x[test]` in project `x`, names the packages of that extra. It reads a requirements file as pip does, so a `--hash` on the next line or a `-c` constraints line names no package. When the report does not run the tests, the sentence reads `The clean-checkout test report did not run the tests: it found Python test files (tests/test_app.py), and pyproject.toml names packages that the report does not install (it installs only the packages of requirements.txt); a .ham/test-command file in the repository, or a file sent with --test-command, names the install and test commands.` A `.ham/test-command` file with a `setup:` line and the test command makes the report run them.

For each command the file records the command, its exit code, the pass, fail and skip counts the test runner printed, and the end of its output, up to 256 KiB for a command (a command that printed more keeps its last bytes and the file marks it as cut; the stage variable `AGENTD_REPORT_TAIL_KIB` changes the size). A pytest summary that also counts the subtests that passed, such as `4 passed, 2 subtests passed in 0.15s`, gives the counts of its tests and leaves the subtests out; a subtest that fails or is skipped is counted under the word pytest prints for it. When one line runs the unittest runner more than once, as `cd tools && python3 -m unittest discover -s a && python3 -m unittest discover -s b` does, the counts of all its `Ran N tests` summaries are added; a `Ran N tests` summary of a child run in the same output, such as one a test prints or quotes, is added too. EVIDENCE.md has a section with one sentence, `ham pull`, `ham watch` and the delivery card of the terminal app show it on a `Tests` line (the terminal app reads it from the zip once the download ends), and a pull request gets it as a comment. The section then lists what the report did, step by step: one line of at most 300 characters for each service step and test step, which keeps the step's result whole; a command too long for its line is cut and ends with `...` inside its backticks. The list holds at most 16 lines: when the steps need more, the lines about the plan stay, the steps fill the rest in their order, and one line, in the place of the first line left out, counts the lines left out, for example `5 more steps are not listed here; evidence/test-report.json lists every step.`; `evidence/test-report.json` always lists every step. When a repository `.ham/test-command` names more than 64 commands, one line says how many the report ran and how many it left out: `The report took the first 64 of the 70 commands of the test command file and left out the other 6: one report holds at most 64 steps.` The only claim is `repository tests pass in a clean checkout: N of N`. It appears when every command exited 0, the counts were read, nothing failed and at least one test passed; N is the number of tests that passed, and skipped tests are counted apart. When pytest commands each name their own test files, as two lines `pytest -q tests/test_a.py` and `pytest -q tests/test_b.py` of `.ham/test-command` do, their counts are added; other commands of one runner may run the same tests (a whole suite and a part of it, the same file twice), so they count as the largest of them. Anything else is a plain sentence of what happened, for example `` `python3 -m pytest -q` exited 1 in a clean checkout; the runner reported 18 passed, 2 failed. `` When pytest stops while it collects the tests, it prints a line such as `Interrupted: 381 errors during collection` and runs no test: the command then has no counts, and the sentence says so, for example `` `python3 -m pytest -q` exited 2 in a clean checkout; pytest stopped while collecting the tests, with 381 errors during collection, so that command ran no test. `` With `-x` (`--maxfail`) pytest prints no such line when a test module cannot be imported: it stops with exit 1, names the module in its short test summary (`ERROR tests/test_app.py`, no `::`) and ends with a summary of errors only, such as `1 error in 0.02s`. Only the lines of that short test summary count, so an output without one (`-rN`) is counted as before. The report reads that as a stop during collection too, so `python3 -m pytest -q -x` gets the same sentence with `exited 1` and `with 1 error during collection`; an `ERROR` line that names a test (`ERROR tests/test_app.py::test_index`) is an error of a test that ran and counts as failed, as before. When more than one test command ran and at least one of them failed, the sentence counts the commands that failed and gives the counts of the first of them alone, for example `` 3 of 8 test commands failed in a clean checkout. The first, `pytest -q tests/test_f.py`, exited 1; the runner reported 46 passed, 2 failed for it. `` When more than one test command ran and every one exited 0 but only some of them have counts, the sentence gives the counts that were read and names the first command without counts, for example `` Both test commands exited 0 in a clean checkout; the runner reported 54 passed, 0 failed for 1 of them; the test counts of `python3 tests/run_mutants.py` could not be read. ``; the claim needs the counts of every command. The lines under the sentence in EVIDENCE.md give each command's exit code and counts, with its skipped tests when it has any.

The commands run with the same package settings (Maven, pip, npm, Go) and the same container runtime as Cline's own session, and with no credential.
The commands of a report share one `HOME` and `TMPDIR`, made under the report's folder (the `TMPDIR` is a short folder of its own made for the report when one could be made, see "Where the report runs" below), and each command gets `LANG=C.UTF-8`, `TERM=dumb`, `CI=1`, `AWS_EC2_METADATA_DISABLED=true` and the session's package, cargo, container and local-server variables, and no other `AWS_*` variable: no `AWS_PROFILE`, `AWS_CONFIG_FILE` or `AWS_REGION`.
That `HOME` contains a `.gitconfig` with the agent's global git identity, not a copy of the engine's file. A repository's own `user.name` takes precedence. To run a command without the global identity, put `GIT_CONFIG_GLOBAL=/dev/null` in front of it in `.ham/test-command`.
So `env -u AWS_PROFILE` in `.ham/test-command` changes nothing in the report: it matters only when the engine runs the same line in its session, and a test that reads `AWS_REGION` sees it in the session and not in the report.
When the repository has a Compose file at its root (`compose.yaml`, `compose.yml`, `docker-compose.yml` or `docker-compose.yaml`) that declares a `postgres` or a `rabbitmq` image, the worker has no Docker daemon to run it, so the report starts the worker image's own local server for it (`ham-services postgres` or `ham-services rabbitmq`, on 127.0.0.1) before the commands and stops it after the last one. Each is a setup step in the file. Its output starts with a line that says which Compose service the local server stands in for and that the Compose container did not run. The commands get `DATABASE_URL`, `BROKER_URL` and `BROKER_PASSWORD` only when the repository's own files name that variable. A server that cannot start is a step shown as `NOT RUN` with the reason, and the commands after it still run. When every command passes with such a server, the sentence adds that the report started a local server in place of the Compose service. A command that exits with a code other than 0, whose output says a connection to the port of a declared server on this machine was refused, while that server was not reachable, keeps its exit code, its counts and its output. Its output starts with a line `NEEDS: postgres: <why>`, the sentence reads `` `bash <script>` exited 1 in a clean checkout while postgres was not available; the runner reported 0 passed, 6 failed. `` and EVIDENCE.md lists each step with what it ran without. The report does not call such a command not run, and it never calls a failed command passed. A command that fails while the server answers is a failed command. The worker image has a local server for `postgres` and `rabbitmq` images only, and for the first service of each. Every other service of the Compose file that names an image, such as `redis`, `mysql` or a second `postgres`, gets no server and no step. The report lists each one at the head of the output of its first command: `NO STAND-IN: compose service cache (redis:7 in compose.yaml) was not started: the worker image has no local server for redis; the Compose container does not run`. EVIDENCE.md has the same line among the steps, and the sentence ends with `The report started no local server for 1 Compose service the repository declares: cache (redis:7); details are in EVIDENCE.md.` The output of the command names up to 8 such services and counts the rest; EVIDENCE.md names the first 3 and counts the others, so the lines of the commands keep their place, and the sentence counts them all. The list says what the report did not start; it does not say that a command failed because of it. Every exit code and count stays as the command gave it, and the list never turns a failed command into a passed one. A service with no image, such as `app` with only `build: .`, is the repository's own code and is not listed. A command that needs a container runtime the session does not have is shown as `NOT RUN` with the reason; it is not a failure, and the report does not claim the tests pass while one was not run.
The same holds for a command whose program the worker does not have.
A command that fills the disk of the session is shown as `NOT RUN` too, with the line the tool printed, for example `` NOT RUN: `cargo test` (ran out of disk: couldn't create a temp dir: No space left on device (os error 28)). `` It needs an exit code other than 0, the words `No space left on device` in the output and no failed test reported by the runner. The commands after it are listed as not run, because the disk is still full, and the report says nothing about whether your tests pass.
The report's checkout, its commands' home, npm cache and temp folder, and Cline's own home and temp folder are on the session's root volume (issue 1346). To leave room for the commands, the report removes the npm cache Cline's session left in its home (`~/.npm`, and the folder that the engine's `npm_config_cache` names inside that home) before its first command; nothing else of that home and nothing of its temp folder is removed. The commands get an npm cache of the report's own (`npm_config_cache` in the report's folder), which is emptied after each command, so a later command downloads a package again (through the session's package proxy when the run has one). pnpm's store and pip's cache are left as they are: pnpm links its files into the checkout, so removing its store would free little.
A command that ran out of disk has a line near the head of its output, after its `NOT RUN` line, that says how much room the volume had and which folders of the run held it, in the form `DISK: <free> MiB free of <size> MiB on the report's volume; the checkout <n> MiB, the commands' home <n> MiB, the commands' npm cache <n> MiB, the commands' temp folder <n> MiB, the engine's home <n> MiB, the engine's temp folder <n> MiB`. Each folder is measured by a walk with a limit on its entries and its time, and a walk cut short reads `at least`.
The worker's tool set has no Gradle, so a repository with a `build.gradle` whose change touched no Gradle code gets `gradle test` from the manifest, the shell answers that `gradle` is not found with exit code 127, and the card reads `NOT RUN: gradle is not installed here` and not "exited 127".
Only a command that starts with the missing program is read this way.
A repository script that runs a missing tool inside, a file of your repository that is not there, and any other exit code stay failures.
When no source names a command and the root `Cargo.toml` is a workspace of more than one member, the harness picks `cargo test`, which runs the tests of every member. EVIDENCE.md says so in a paragraph under the sentence: `The repository names no test command, so the harness chose `cargo test` from the manifest (Cargo.toml). It runs the tests of the whole workspace, 14 members.` A manifest with a `[package]` runs that package alone, so it gets no such paragraph.
To make the report run the commands you want, list them in `.ham/test-command`: it is the first source after a file sent with `--test-command`, and the report does not read `AGENTS.md`. For one run, `--test-command <file>` sends a file of your own in the same form, and its commands replace the repository's file for that run (see "Options for one run"). The same file names the command of any layout the list above does not know.
A command of the lifecycle log or the goal card that holds text inside `$( )` or backquotes (inside single quotes too), or a placeholder in angle brackets such as `<goal check 2 files>`, is the agent's shorthand and not a command: the report runs nothing for it, lists it as `NOT RUN` (could not read the command: could not run as written: ..., from the run log LOG.md or the goal card GOAL.md) and goes on with the next command. A redirect such as `< /dev/null` or `2>err.txt` is no placeholder. A line with shell syntax, such as `&&`, `;` or a pipe, from any source (a log or goal-card row too), and a command substitution `"$( )"` with quotes of both kinds inside it from `.ham/test-command` or the file sent with `--test-command`, runs through `sh -c` once `sh -n` has read the whole line; when commands are joined by `;` or a line break and an earlier one fails, the line ends with the exit code of the first command that failed, even when its last command passed: `false; true` reads as exit 1, and a failure the next command reads with `$?` counts as handled, and failures inside a sourced file do not count (in `source venv/bin/activate; pytest -q` a failed probe inside `activate` is not the line's, nor is a nonzero status of the file's last command), though a `source` of a missing file still fails the line, while `false && true` exits 1 and `false || true` and `false | true` exit 0 as the shell gives them. A line that cannot be read is listed as `NOT RUN` with what the reader or the shell found, for example `` NOT RUN: `pytest 'tests` (could not read the command: a single quote is never closed). ``, and a `setup:` line that cannot be read stops the commands after it. A line the shell cannot check, because the check does not start, gives no answer or takes over 10 s, is listed as `NOT RUN` with that cause as well.
A follow-up of a run that reported done that writes no log and no card of its own finds its test command from `.ham/test-command` or the project's layout, and no longer from the earlier run's log.
When no source gives a command, the sentence `No test command was found, so no clean-checkout test report was made` goes on with the list of where the report looked (the test command file, the run log and the goal card with the folder it read them in, `.ham/lifecycle` or the `lifecycle` folder `.ham/records` names, or that the records are off, and each layout above, with test files named `test_*.py` or `*_test.py` at the root or in a `tests` or `test` folder) and says that a `.ham/test-command` file in the repository, or a file sent with `--test-command`, names the command.

While the report runs, the screen says so. The run shows `active (running the repository's tests)` in place of `active (green)`, and the live row says which command of how many is running and how long it may run, for example `Running the repository's tests: command 2 of 2 (up to 5 min).` The stored phase of the run, which `ham runs` shows, does not change.

Each command may run for 5 minutes. A command that goes over is stopped, and the `Tests` line says which one and how long it had: `` `python3 -m unittest test_docs_set` timed out after 300 s; the commands that finished are listed in the report. `` The commands of a report share no time of the report's own (issue 1296): each has its own limit, and the only other bound is the run's deadline, which is the run's longest time (`run.max_run_hours`, or `--max-run-hours` on a start) less 3 minutes that the end of the run keeps. A report with three whole-crate suites runs all three to their ends in a clean checkout, also when the checkout and the suites take more than 8 minutes in all, and a command that goes over its own limit is stopped alone: it is listed with its result and the next command starts. A stage can turn on one overall time for the checkout and all commands with the stage variable `AGENTD_REPORT_BUDGET_S` (off unless the stage sets it); a command then gets only what is left of it, and a command that is stopped there says that it was stopped when the report's overall time ran out, and EVIDENCE.md names that variable in place of the limit for one command. This holds when the end of its output shows build lines as well: the sentence then says both that the time ran out and what the output showed. Every stop names the one setting or rule that caused it: the limit for one command (`run.report_command_minutes` and `AGENTD_REPORT_STEP_S`), the overall time a stage turned on (`AGENTD_REPORT_BUDGET_S`), or the run's deadline (`run.max_run_hours` and `--max-run-hours`), whose sentence reads `` `cargo nextest run -p delivery --test all` was stopped after 70 s, when the run's deadline came; the commands that finished are listed in the report. `` When a command was stopped, the sentence also shows what the commands that finished did, so a stop never hides a red result: `` Commands that finished: `cargo nextest run -p agentd --test all --no-fail-fast` exited 100 with 8,403 passed, 1 failed of 8,404. `` It names every command that finished, the first three by name and the others as a count, whether its tests passed or failed: one where nothing failed reads `` `make unit` ended with exit 0 and 12 of 12 passed ``, and a command whose counts could not be read is named with its exit code: `` `make lint` exited 1; counts not read. `` The lines of EVIDENCE.md list the exit code and counts of every command, whatever the report's status. When a command stopped at its own limit and then the run's deadline, or a stage's overall time, ended the report before the next command started, the sentence keeps the stopped command's own words and adds the time that ended, the commands that never started and the one setting that would have let them start: `` The run's deadline came before every command ran: `make last` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start. `` Each such command is listed in EVIDENCE.md as not run, `` `make last`: not run (the run's deadline came before it started). `` `ham pull`, `ham watch` and the terminal app add the setting that would have changed the stop. For a command stopped at its own limit they name twice the longer of the time the command had and 5 minutes, up to 465, so the advice always allows more than the stage does now; a command stopped at 465 minutes gets none. For a stop at the run's deadline they name `ham config set run.max_run_hours <hours>`, since a longer limit for one command would not have changed it. A command stopped while the end of its output showed build lines (`Compiling`, `go: downloading`, `[INFO] Downloading`) and no line of a test that began says that instead. For cargo, the report knows the line that marks the start of tests. When a cargo command stops with build lines and no test-start line, and the report kept its whole output, the sentence is: `` `cargo test` was stopped at its limit of 300 s while it was still building: its output shows build work and no test that began, so this report says nothing about the tests. `` For other commands, and for an output whose start was cut off, the sentence is: `` `npm test` was stopped at its limit of 300 s; the end of its output shows build work, and the report cannot tell whether a test began, so it says nothing about the tests. `` Neither case counts as passed or failed, and the command's line in EVIDENCE.md reads `` `cargo test`: stopped after 300 s while still building, no test result. `` The still-building sentence names both ways out: `` A narrower command in `.ham/test-command`, or a longer limit with `ham config set run.report_command_minutes <minutes>`, lets the tests run. `` `ham pull`, `ham watch` and the terminal app put their advised number in place of `<minutes>`. When the run's deadline stopped the command, the second way out is `` a longer run with `ham config set run.max_run_hours <hours>` ``. When the repository names no test command and the report chose `cargo test` itself from `Cargo.toml`, such a build is listed as not run, also when the report kept only the end of its output: `` NOT RUN: `cargo test` (still building after 300 s; name a narrower test command in .ham/test-command or raise run.report_command_minutes). Raise the limit with `ham config set run.report_command_minutes 10`. `` The number is the one a command that timed out at the same limit gets (twice the larger of the limit and the stage's 5 minutes, in whole minutes); a command stopped at the largest limit gets none. EVIDENCE.md, the pull request comment and the `Tests` line of `ham pull`, `ham watch` and the terminal app show the same line, with `ham config set` once. The report then counts the command as neither passed nor failed. When the run's deadline stopped such a build (or the overall time a stage turned on ran out), the line is that of a command stopped there. For the run's deadline it names `ham config set run.max_run_hours <hours>`, never `run.report_command_minutes`, because a longer limit for one command would not have changed it. For a stage's overall time it names `ham config set run.report_command_minutes <minutes>`, with the advised number in place of `<minutes>` on the `Tests` line of `ham pull`, `ham watch` and the terminal app, because that setting lengthens the stage's overall time by as much as it raises the limit, and EVIDENCE.md names the stage variable `AGENTD_REPORT_BUDGET_S`. By default such a command has the whole limit, so a build and its tests that finish inside it give their counts. The stage variable `AGENTD_REPORT_GUESS_BUILD_S`, a number of seconds from 1 to 27900, turns on an early stop: that command is then stopped once it has only built for that long. Unset, `0` or `off` leaves the early stop off. EVIDENCE.md has a paragraph of its own for a stopped command: `` `cargo test` was stopped at the limit of 300 s. `` It names the setting `run.report_command_minutes` and the stage variable `AGENTD_REPORT_STEP_S` that set the limit. Set it with `ham config set run.report_command_minutes 10`: whole minutes, 1 to 465 (as long as a session lives). The value 0, or no value, leaves the stage's own limit, which is 5 minutes unless the stage says otherwise. A stage that turned on an overall time (`AGENTD_REPORT_BUDGET_S`) has it lengthened by the same time. The report never gets more than the run's own time limit allows: it may use what is left of the run's time less 3 minutes, and with less than 1 minute left after that it makes none and says so.

Where the report runs (issue 1294): the checkout is in a folder of the worker's own data folder, and the commands get a temp folder of their own that is short, made new for the report under the data folder or under `/tmp` (a folder that is not there, owned by the test user, mode 0700), and removed when the report ends. The path is short enough that a Unix socket a test makes in `TMPDIR` fits the 107 bytes the system allows, so a test that passes in the session does not fail in the report for the length of its temp folder. The first command's line in EVIDENCE.md says where the commands ran: `` The commands ran in /var/lib/agentd/<run>/direct/report-<id>; their temp folder was /var/lib/agentd/r<id>, so it may differ from the session's. `` The temp folder of the session is not that folder, so a test that reads its own `TMPDIR` as a path of a given form can see a difference; the shared folders `/tmp`, `/var/tmp` and `/dev/shm` are the same as in the session, also when the temp folder is made under `/tmp`.

The report records what the repository's own commands did in a clean copy of the delivered head. It never changes the outcome label or the exit code of `ham`, and it does not say the tests are meaningful. It is on by default. Switch it off with `ham config set report_tests off`; `ham config unset report_tests` turns it on again. Each command runs to its own limit, 5 minutes by default, and the commands share no time of the report's own, so the report lasts as long as its commands do, up to the run's own time limit less 3 minutes; a run you cancel or one that ran out of time makes no report, so `ham cancel` does not wait for it.

### The risk report

Both zips hold `RISK.md` and `evidence/risk.json`, unless the policy below switches them off: an advisory report on how risky the run's own change is.
The delivery steps compute it outside the session, and the packager puts it into both zips.
The copy in the zips is the one that includes the commands the harness observed in the clean checkout. The bundle validator also writes a copy to `runs/<runId>/deliverable/risk.json` after the change passed its checks, without those commands, so its verification gaps floor and its disposition can differ from the zip's. The delivery stack grants that one write; where the stage's bucket refuses it all the same, the refusal is logged and changes nothing else.
The zip of a flattened export (the one repair after a secret finding, delivered as a zip) is one root commit without the commit the run started from. Its `RISK.md` then says that the report could not be computed, and gives no disposition.
A table scores eight dimensions from 0 to 3 by fixed rules over the diff from the base to the head: diff size, production blast radius, reversibility, specification ambiguity, verification gaps, credentials and data sensitivity, architectural novelty, and dependency, CI and infrastructure impact.
Each score is a floor: the lowest number the diff alone supports. `evidence/risk.json` names the signals behind each one (changed lines, the top-level folders touched, migrations, `TODO` markers added, source files changed without a test file, sensitive paths, new build manifests, and the dependency, CI and infrastructure files).
The report also lists the commands the harness ran in the clean checkout, with the exit codes it saw ([The test report](#the-test-report)). Apart from them it lists what the run's own lifecycle log said about the same commands. No floor uses that second list.

The total is the sum of each score times its weight (the score is the floor, unless the model part below raised it), and it gives one of three dispositions:

| Total | Disposition |
| --- | --- |
| 0 to 5 | `agent-ready` |
| 6 to 10 | `agent-draft` |
| 11 or more, or any hard stop | `human-led` |

A hard stop is a condition that needs a person's review whatever the total: a changed path that matches a hard-stop glob (a renamed file counts for both its old and its new path), an added line that matches a hard-stop pattern, a change of the policy file itself, or a policy file that cannot be read.
The report is advisory. It changes no check, no outcome label, no delivery and no pull request; a disposition is only a recommendation in the report.

The policy is read from the commit the run started from, never from the run's own head, so a run cannot change the policy that assesses its own change.
Its default place is .ham/policy/pr-risk.toml in your repository. To keep it somewhere else, commit a one-line file .ham/policy/path that names the path, for example config/review/risk.toml.
A run that changes the policy file or .ham/policy/path still gets the report of the old policy, and the change is a hard stop.
Without a policy file the built-in policy applies, and the report says so: no hard stops, weight 1 on each dimension and the thresholds above.
A policy file that does not parse is a hard stop, and the built-in rules apply. So is a glob in `generated` or `hard-stops.paths` that is longer than 1,024 characters or does not compile, and globs of those two lists that are longer than 65,536 characters together.

An example policy (every key may be left out):

```toml
report = "on"                     # "off": no RISK.md and no risk.json for runs on this base
model = "on"                      # "off": no utility-model scores; the report is the fixed rules' alone
generated = ["gen/**", "**/*.pb.go"]   # left out of the diff size
exempt = ["docs"]                 # change kinds that raise no hard stop of the lists: docs, tests, generated

[dispositions]
agent-draft = 6                   # a total from 6 is agent-draft
human-led = 11                    # a total from 11 is human-led

[hard-stops]
paths = ["payments/**", "src/identity/**", "**/migrations/**"]
patterns = ["(?i)skip[_-]?auth", "DISABLE_RATE_LIMIT"]   # Rust regular expressions, matched against each added line

[dimensions.data-sensitivity]
weight = 2
anchors = ["no sensitive path", "a configuration file", "identity, access or payment code", "keys or environment files"]

[dimensions.diff-size]
weight = 1
```

The dimension keys are `diff-size`, `blast-radius`, `reversibility`, `spec-ambiguity`, `verification-gaps`, `data-sensitivity`, `architectural-novelty` and `dependency-ci-infra`. Each takes a `weight` from 0 to 100 and four `anchors`, the words of 0 to 3 that `RISK.md` shows.
To switch the report off, commit `report = "off"` in the policy file. Runs that start from that commit then deliver no `RISK.md` and no `risk.json`, except the zip of a flattened export described above, which cannot read the switch and holds the two files that say the report could not be computed. The switch takes effect from the run after the commit, because the run that changes it is still assessed by the policy of its own base.
#### The model part of the risk report

A small helper model, the utility model, can add its judgement to five dimensions that rules read poorly: production blast radius, reversibility, specification ambiguity, verification gaps and architectural novelty.
After the bundle validator wrote the fixed report, the run-session op `score-risk` makes one call to that model. The call carries your prompt, the changed paths, the fixed floors and an excerpt of the added lines. The prompt and the added lines are redacted and cut first; the excerpt holds at most 40 files, 120 lines a file and 24,576 bytes in all.
It never carries what the coding agent said about its own work. The call uses the service's own role, never the credentials of the agent's session.
The model answers a score from 0 to 3 and its evidence for each of the five, and the op writes the answer to `runs/<runId>/evidence/risk-model.json`. Both zips hold that file in `evidence/`.

Fixed code decides how the answer counts, never the model:

- Each of the five scores is the highest of the fixed floor, the model's score and, where the model's answer was missing, malformed, out of range, without evidence or about a path the change does not hold, an uncertainty floor of 1. So missing evidence never scores 0, and the model can raise a score but never lower a fixed floor. A score whose evidence the report does not accept still counts as a raise and is shown as `<n> (unsupported)`.
- The report never says that your run was tested or verified. Evidence of the model that uses such a word is left out, and that dimension is uncertain.
- The other three dimensions keep their fixed floor. The total and the disposition are computed from the scores; the hard stops are the fixed rules' alone, so the model can never clear one. A total, a disposition or any other member in the model's answer is ignored and named in the record's `ignored` list.
- A call that fails or times out (after one retry) makes all five uncertain. The run, its outcome label and its delivery go on as before.
- The packager uses the record only when it names the same run, base commit, head and policy SHA-256 as the report, and the same fixed rules. A record of another head, for example one written before a repair session moved the head, is not used, and `RISK.md` says why.

`RISK.md` then shows the floor, the model's score, whether the dimension is uncertain and the score that counts, under the model's id, the SHA-256 of its pinned prompt and answer schema, and the version of the rules of each half (the Rules and Model rules lines). The model's evidence is listed as the model's own words, not as facts the rules found.

To switch the model part off for runs on a base, commit `model = "off"` in the policy file. The report is then the fixed rules' alone, and no call is made. The default is `model = "on"`.
The stage serves the call only when its utility model's row in `crates/ham-core/assets/utility-models.json` holds a passing smoke record for risk scoring (`purposes.risk-score`) of the pinned prompt this release sends, and the stage's purpose list (`HAMH_UTILITY_PURPOSES`) names `risk-score`. The row of this release holds no such record, so every report of this release is the fixed rules' alone, and `RISK.md` says that no model result was recorded.

### Clone the repository

Create a local git repository with:

```bash
ham clone <runId> [dir]
```

Clone downloads the zip the same way pull does. It reads only `repo.bundle` to build the repository. The default directory is `./<repo name>`.

Clone compares the tree with the zip's `src/`. Every file's path, blob id and mode must match.

Clone needs git that runs. The destination must not exist or must be empty. An empty destination cannot be the directory you stand in.

The clone has no remote. The zip stays in the download directory.

The output has this shape:

```text
cloned run <runId> into <dir>
  branch harness/<runId> at <12-character commit> (<n> commits, <n> files)
  tree equals the zip's src/ (path, blob id and mode of all <n> files)
  zip kept at <path> (sha256 <12 characters>)
  no remote is set. To publish it: git -C <dir> remote add origin <url> && git -C <dir> push -u origin harness/<runId>
  or push the run to another repository in one step, with your own git credentials: ham push <runId> <git-url>
```

The publishing command shown there is:

```bash
git -C <dir> remote add origin <url> && git -C <dir> push -u origin harness/<runId>
```

### Get the code into another repository

To put the run's code in a git repository on another server, push it:

```bash
ham push <runId> <git-url> [--branch <name>]
```

`ham push` does three things:

1. It downloads the run's zip like `ham pull` and `ham clone`. The zip stays in the download directory.
2. It builds a temporary repository from the zip's `repo.bundle` and checks the files against the zip's `src/` folder, as `ham clone` does. The temporary directory is named `.ham-push-<runId>-...` and sits beside the zip. It is removed when the command ends, also when the push fails.
3. It runs `git push` with your own git: your git configuration, your credential helper, your SSH agent and keys, and `GIT_SSH_COMMAND` if you set it. `ham` holds no token and asks for no password. Git may ask for a passphrase or password on your terminal, as it does for any push.

The run's branch, `harness/<runId>`, goes to the remote branch of the same name. `--branch <name>` picks another remote branch name, for example `--branch main`. The push is never forced. If the remote branch already has other history, git rejects the push; push to a new branch name instead. No remote is added to any repository, so the URL is stored nowhere.

The URL can be `https://host/group/repo.git`, `http://host/...`, `ssh://git@host/group/repo.git`, `git@host:group/repo.git`, `git://host/...`, `file:///path/repo.git` or a path on your machine. A relative path starts from the directory where you run `ham`.

`ham push` refuses a URL that carries a credential, such as `https://user:<password>@host/...`, `https://<token>@host/...` or `ssh://user:<password>@host/...`. It exits 2 before it downloads anything, and its message does not repeat the URL. Give the plain URL and let git find your credentials. It also refuses a URL that starts with a dash, a transport helper such as `ext::...`, other schemes, and spaces or control characters.

`ham push` has no GitHub or GitLab code and uses no API token. It works with any git server. It needs git that runs, like `ham clone`.

The result is on standard output:

```text
pushed run <runId> to <url> as branch <branch>
  head <12-character commit> (<n> commits, <n> files), built from the zip's repo.bundle
  the temporary repository beside the zip was removed; the zip is kept at <path> (sha256 <12 characters>)
```

Git's own lines go to standard error, so a script reads only the result:

```text
To <url>
 * [new branch]      harness/<runId> -> harness/<runId>
```

With `--json`, standard output is one object with the fields `runId`, `url`, `branch`, `pushed` (true), `head`, `commits`, `files`, `partial` and `zip` (`path`, `sha256`, `artifactId`). A blocked run's partial zip is pushed too. A notice on standard error says so (`ham: run <runId> did not complete: pushing its partial delivery, the work so far and not a finished result`), and `partial` is true.

The exit codes are 0 for a push, 1 for an error (the run has no zip yet, git is missing, git rejected the push) and 2 for a usage error. When git fails, `ham` prints:

```text
ham: git push failed (exit <n>). ham never forces a push: if the branch already has other history, push to a new branch with --branch <name>. Otherwise check that the URL is right and that your own git credentials (your SSH key or credential helper) may write to it
```

Use `ham clone <runId>` if you only want a local repository and will add a remote yourself. Its output also names `ham push`.

### The download link

Get a presigned link for the newest zip with:

```bash
ham link <runId>
```

It prints:

```text
<url> (expires <time>)
```

The link lasts 15 minutes. It expires sooner if your credentials expire first.

Anyone holding the link can download until it expires. Treat the link as a secret.

### The pull request

Get the pull request link with:

```bash
ham pr <runId>
```

It prints:

```text
PR <url> (run <runId> <status>)
```

An `--s3-only` run that delivered prints this line with its own status, which is `complete`, `paused` or `stalled`:

```text
run <runId> has no PR by design (status complete): this run's delivery is the zip and a local git repository, with no pull request; get the code with `ham pull <runId>` (the zip) or `ham clone <runId>` (a git repository on this machine)
```

A run on a repository delivers a zip as well. When it changed no file, or its push failed, it opens no pull request. Its line says so, then how the run ended and the run's own detail, which names the reason, then the same two commands:

```text
run <runId> has no PR (status complete): no pull request was opened for this repository run. How the run ended: <outcome>. <detail>. Get the code with `ham pull <runId>` (the zip) or `ham clone <runId>` (a git repository on this machine)
```

When `ham` cannot read the run's target, the line reads `run <runId> has no PR (status complete).`, then how the run ended and the two commands.

A run on a repository that is still going prints:

```text
run <runId> has no PR yet (status active)
```

A zip-only run opens no pull request at any time. While it is still going it prints:

```text
run <runId> has no PR by design (status active): this run delivers the zip and a local git repository, with no pull request; once it has delivered, get the code with `ham pull <runId>` (the zip) or `ham clone <runId>` (a git repository on this machine)
```

A run that ended blocked or was cleared delivered nothing and opens no pull request. It prints:

```text
run <runId> has no PR and opens none (status blocked): the run ended without a delivery. This run's work stays saved: ham pull <runId> --snapshot downloads it.
```

The last sentence says where the saved copy of the run's work is. A run whose events show no copy reads "ham pull <runId> --snapshot downloads this run's last saved copy, if it saved one."

A run that started from another run (a follow-up, or a retry of a blocked run) adds one sentence that names that run and where its work is. When that run delivered, it reads:

```text
This run started from run <earlierId>, which delivered its work: ham pr <earlierId> shows its pull request if it opened one, and ham pull <earlierId> downloads its zip.
```

When that run ended blocked or was cleared, it reads "This run started from run <earlierId>, which delivered nothing either: ham pull <earlierId> --snapshot downloads its last saved copy, if it saved one." When its status cannot be read, the sentence names both `ham pr <earlierId>` and `ham pull <earlierId>`, each with "if".

The title of a pull request is `ham: ` and the first line of your prompt, cut at 120 characters; when the prompt holds exactly one line that starts with `Task:` outside a fenced code block, the text after `Task:` on that line takes the place of the first line, so parallel runs whose prompts share a header get titles of their own tasks. The marks of a Markdown heading on that line are left out: `# Fix the parser` gives `ham: Fix the parser`. A heading with no text counts as a blank line.
A first line that is exactly a sentence that bans the docs, such as `Write no AGENTS.md docs.` with no list mark, emphasis or quotes around it, is left out too, and the title comes from the next line.
A line that says more than the ban, such as `Fix the parser and write no AGENTS.md.`, stays the title.

Only CodeCommit repositories support pull request delivery. The service requires the name to be covered by the stage's repository names. These names start with `hamh-e2e-` unless the operator chooses others at setup. The repository must be in the stage's own account and Region. It must also be on the stage's allowlist.

List the allowlist with:

```bash
ham doctor
```

`ham doctor` prints one line for each entry of the allowlist below its checks.
Only the operator, the identity that runs `./setup.sh` for the stage, may change the allowlist with `ham-admin`.
The full setup, `./setup.sh --full`, installs `ham-admin` beside `ham`.
You follow [Allow a repository for pull requests](../README.md#allow-a-repository-for-pull-requests) to use `ham-admin`.

The pull request goes from `harness/<runId>` into `main`. Its title starts with `ham: `. Your prompt's first line follows, or the task of its one `Task:` line, cut at 120 characters.

The description starts with the outcome label. Next come the run id, model and wall time. For a run of more than one session the wall time is the whole run, from its first session's start to the plan of its delivery, as in `Wall time 10h 13m 39s over 2 sessions (last session 2h 24m 8s).`; `EVIDENCE.md` shows the same whole time. Cline's last message follows as a quote, cut at 6,000 characters. The whole message goes in the first comment. Another line says the harness checked nothing in the pull request.

A run with `--s3-only` opens no pull request. An unchanged final tree also opens no pull request, and a tree that differs from the start only by the DOX starter the harness wrote counts as unchanged. Its detail says:

```text
no pull request: Cline left the repository unchanged
```

If opening the pull request fails, the zip still gets built. The run still completes, with this detail:

```text
pull request not opened: <reason>
```

The detail reads as sentences. When a sentence stands before either text, the text begins with a capital letter, for example `The run used 3 sessions. No pull request: Cline left the repository unchanged`.

GitHub and GitLab targets are not supported.

Before delivery, the service inspects the bundle. These findings block delivery and leave no zip:

| Finding | Check | Applies to |
| --- | --- | --- |
| Secret | gitleaks over new commits | Every run |
| Engine configuration change | `.cline/hooks/`, `.cline/plugins/`, `.cline/agents/`, `.clinerules/hooks/`, `opencode.json`, `opencode.jsonc`, `.opencode/` | Every run |
| Workflow file change | Any file under `.github/workflows/` | Runs that target a repository |
| Build specification change | `buildspec.yml` at the repository root | Runs that target a repository |
| Large file | Over 2 GB | Every run |
| Large bundle | Over 2 GiB | Every run |
| Disallowed path | Outside allowed paths | Every run |

Rule files named `.clinerules/*.md` and `.cline/rules/*.md` pass.

The harness commits the files Cline left before the session ends. A file that Cline never added to git is first scanned with the same secret scan, and a file the scan flags is left out of that commit. Such a file can be a record that your project's tests write, with a digest under a name such as `record_key`. It stays in the run's copy of the end, and `ham pull <runId> --snapshot` downloads it. The run's card names how many files were left out, the rule and the first file; the one ending in which it does not is named near the end of this paragraph. A file that Cline added to git or committed is not left out: a secret in it blocks the delivery as the table says. The scan may take as long as the copy of the run's end, two minutes, and it also runs when the session stopped on its time limit or hands the run over to a new session. When the scan does not end in that time, or when the session could save no copies of the work, the commit holds every file. When the copy of the end was not saved, the harness commits the files it left out after all; if that commit fails too, the files stay out and the harness tries the copy of the end once more, and when that try fails as well, the card says that the copy of the end was not saved and `ham pull <runId> --snapshot` downloads the newest copy there is. A session that hands the run over leaves such a file out too, and the next session puts it back into its work tree from that copy, untracked, before Cline starts: the copies of the next session hold it, and the end of the run's last session leaves it out again and names it on the card. A session that cannot put such a file back does not start, and neither does one whose session before left no summary while that session's copy of the end is not the commit the new session starts from: the run starts it again, or ends with the work of the session before, whose copy holds the file. In that ending the card does not name the file, and the run's detail says what failed, after `carry:`. To keep such files out of every run, add them to the repository's `.gitignore`.

A git host runs workflow files. The pull request check runs the root `buildspec.yml`. So a run that targets a repository refuses a change to either, unless you let it take workflow files.

#### Workflow files in a pull request

The setting `run.delivery_workflow_files` is off by default. `ham config set run.delivery_workflow_files true` turns it on for your next runs: their pull requests take files under `.github/workflows/`. Either is enough. A root `buildspec.yml` stays refused either way, because the pull request check runs it. A zip run takes both files whatever the setting says. With the setting on, the run's detail, `EVIDENCE.md` and the pull request description name each workflow file the pull request holds:

```text
The pull request holds a workflow file (.github/workflows/codeql.yml); a git host that runs such files runs it once the branch is pushed there.
```

Cline is told so too: the block before your prompt says that the pull request takes files under `.github/workflows/` and refuses a root `buildspec.yml`. A stage that predates the setting refuses a start with it on, and `ham` names the key and the two ways out. A run that `ham resume` or `/retry` starts keeps the setting of the run it comes from.

With the setting off, the delivery of a run that changes a workflow file is refused, and the reason names the setting: `a pull request takes it after ham config set run.delivery_workflow_files true (your runs) or HAMH_DELIVERY_WORKFLOW_FILES=on (every run of the backend)`, then the way to get the work back and the saved copy (`ham pull <runId> --snapshot`).

#### Changes a run holds back

Cline holds back a change the delivery would refuse, and it keeps that change under `.ham/held-back/` in the work tree: the file at its own path below that folder, or one patch file. The block before your prompt tells it to, and never to keep such a change outside the work tree, because the files of the session's own temporary folder are gone when the session ends. The harness commits what the tree holds at the end of the session, so `.ham/held-back/` is in the run's saved copy (`ham pull <runId> --snapshot`), in the delivered branch and in the zip. The delivery checks match `.github/workflows/` and `buildspec.yml` at the root of the repository only, so a copy below `.ham/held-back/` is an ordinary file. `EVIDENCE.md` and the pull request description list what the folder holds, under "What the run held back": the count of the files, the first 20 paths and where they are. To deliver such a file, move it to its own path, with the setting on for a workflow file, or start a follow-up with `--s3-only`.

A run with the zip target (`--s3-only`) delivers a workflow file or a root `buildspec.yml` in its zip. Nothing runs a zip. When the run added or changed such a file, the run's detail names it:

```text
The zip holds a workflow file (.github/workflows/ci.yml); it runs only if the code is pushed to a git host that runs such files.
```

The same sentence ends the Detail row of `EVIDENCE.md` and is the `zipHolds` member of `evidence/direct.json` in the zip. It names the files changed since the commit the delivery check judges from. For a follow-up of a run that delivered, that is the commit the follow-up started from, so a workflow file the earlier run delivered is in the zip as well and is not named unless the follow-up changed it. For a follow-up of a run that delivered nothing, such as a blocked run, the check judges from where that earlier run started, and its files are named too.

`ham clone` and `ham push` use the zip as it is. `ham push` pushes such a file to the git URL you give, with your git credentials.

Cline is told which kind of run it is in. At the start of every session, the harness puts one short block before your prompt. In a zip run the block says that the run delivers only a zip, that a zip takes these files, and that Cline should name each one it adds in its last message. In a run that targets a repository it names the repository, says that the delivery refuses a run that adds, changes or removes such a file, and asks Cline to hold such a change back and name the file in its last message. With `run.delivery_workflow_files` on it says instead that the pull request takes files under `.github/workflows/` and refuses a root `buildspec.yml`. After those sentences, a run that targets a repository is told what the delivery does after the session: the harness commits what the tree still holds, pushes the head to the branch `harness/<run id>` and opens the pull request itself, the branch `harness/<run id>/direct` of Cline's checkout exists only in the session, and that delivery is no `NOT DONE` item. It is also told to keep a change it holds back under `.ham/held-back/`, never outside the work tree, and which setting lets a pull request take workflow files. A follow-up with `ham continue` is also told where its pull request goes: into the destination of the earlier run's pull request once that one is merged or its branch is gone, otherwise into the earlier run's branch while it still points at the commit that run delivered, and no pull request opens when that branch moved. A follow-up with `ham continue`, a run that `ham resume` starts and a run started again with `/retry` are told the same way, each for its own target. The block also comes before the first prompt of a fresh chat inside a session, because that chat starts without the earlier conversation. When the harness committed the DOX starter before the first prompt, the block ends with one sentence that names that commit, the head the repository had and the starter's files. The block states a fact about the run, and the target of the run sets what it says (`--s3-only` for a zip, a repository for a pull request). `ham config set run.delivery_note off` switches the block off for your next runs: Cline is then told nothing about the delivery, and your prompt is the first thing it reads. A follow-up with `ham continue` takes the setting your config has when you start it; a run that `ham resume` or `/retry` starts keeps the setting of the run it comes from. A prompt that begins with a slash follows the block like any other prompt: Cline reads no prompt it gets from the harness as one of its commands, so the text reaches the model either way. Cline still decides when its work is done. The zip says what Cline was told: `EVIDENCE.md` quotes the block under "What the harness told Cline about the delivery", `evidence/direct.json` holds it as `deliveryNote` of the summary, and the Detail row of `EVIDENCE.md` ends with the sentence about a workflow file that the run card shows; `evidence/direct.json` in the zip holds that sentence as `zipHolds`. A session that ended before Cline got its first prompt records no block. A stage of a version before the block tells Cline nothing, and Cline then reads only the rule in your rules file.

When a repository run is blocked for such a file and for nothing else, the reason names the file. It ends with the way to get all of the work back:

```text
To get all of this work as a zip, start a follow-up run with `ham continue <runId> --s3-only '<prompt>'`. A zip run delivers such a file.
```

The follow-up starts on the work the blocked run left. Its zip holds that work, the file included, and what your prompt adds. If the blocked run allowed third-party copies, the command in the reason carries `--allow-third-party` too.

The blocked reason of every run that saved a copy ends with where the work is. When the service saved the end state, the reason ends with this sentence, which names the engine that ran:

```text
The run's work is saved as Cline left it. Download it with `ham pull <runId> --snapshot`.
```

When the newest copy is from before the end, the reason names its time. That is the case when the session died before it could save the end state:

```text
The run's last snapshot was saved at <date> <time> UTC. Download it with `ham pull <runId> --snapshot`; it does not hold work done after that time.
```

The reason names a snapshot only when the run saved one. A run has no snapshot when its session never started, failed while it was set up, or died before its first copy; when the session could not save copies at all; or when the copy of the end could not be stored and no copy was made before it. When no follow-up brings the work back and there is no snapshot, the reason ends with `The run has no snapshot to download.` When the run changed no file, it ends with `The run changed no file, so there is no work to download.`

A follow-up of a blocked run is checked from the commit the blocked run started from. So the work of the blocked run is checked again:

- A workflow file or a root `buildspec.yml`: a follow-up on the same repository is refused again while its result holds the file. A follow-up with `--s3-only` delivers the file in its zip.
- An engine configuration change: a follow-up is refused again while its result holds the change.
- A secret beside another refusal: a follow-up is refused again while its work holds the other refusal. Once only the secret is left, the follow-up gets its own repair attempt and is delivered as one new commit of its final tree, scanned again. The reason ends with the sentences in the block after this list.
- A secret alone: see "When the secret scan refuses a run" below. A follow-up with `ham continue` is delivered as one new commit of its final tree, so it is refused only for what that tree still holds.
- A third-party copy: a follow-up is refused again, because the check also reads the third-party files the blocked run downloaded. With `--allow-third-party`, the follow-up delivers the copy and reports it as a finding.

The reason of a run refused for a secret beside another refusal says:

```text
A follow-up of this run is refused again while its work holds the other refusal. Once only the secret is left, the follow-up gets its own repair attempt and is delivered as one new commit of its final tree, scanned again. With `run.secret_repair` off it ends blocked for the secret instead, and a follow-up of that run is delivered the same flattened way.
```

These checks concern delivery safety. They do not judge the quality of the work.

### When the secret scan refuses a run

The delivery check runs gitleaks over every commit of the run, with its default rules and the harness's own allowlist for the generic key rule (`generic-api-key`) alone: an API operation name (a service name, a dot or colon and a camelCase operation, such as a fake service's tests name it) under a name that holds no credential word, and a pagination cursor in a next-token, page-token or continuation-token field of a test file, are no finding of that rule, and every other rule still judges the same text. Its matches can be text that only looks like a key: a sentence of a goal card, a field of digests, a parameter name, a model id. A run that the scan refuses for its findings alone is not lost:

1. The harness starts one more session of the same run. Its first prompt lists each place the scan flagged by rule, file, line and commit, never what the scan matched, and asks the engine to remove a real credential and to remove text that only looks like one or describe it in plain words. In code, the engine may rename an identifier (a parameter named `tokens`) or move a non-secret literal such as a model id into a named constant that the code and its tests use, so the tests keep passing. The prompt tells the engine never to write what a flagged place holds in a message, a commit message or a file, never to split, encode or assemble a value at run time so that the scan no longer finds it, and to treat a place it is unsure of as real and remove it. The session has no fixed limit of its own: it gets what the run's total time (`run.max_run_hours`) leaves, up to the longest one session lives less the 900 s every session keeps for its end (the copy of the end, the scan and the delivery steps), so a repair is not cut off at a fixed hour. A run that has used its whole time gets no repair session and ends blocked, with the reason that names the findings. The prompt names at most 50 places and says how many more the scan flagged. The rest of the prompt (the task and the facts of the restart) is context only. The run's events show a `run.waiting` event of kind `secret-repair` with the same places; the conversation shows it as a notice and the run card as a `Repair` row. The outcome of the run is the outcome of this session, and the `run.completed` detail says so. When the session is lost, the session that replaces it is told the same places. The zip holds the test report of the head it delivers.
2. After that session the harness delivers the final tree as one new commit: for a pull request its only parent is the commit the run started from; a zip holds a bundle with one root commit. It scans that commit again with the same rules: for a pull request the new commit itself, for a zip what the run changed from the commit it started from (as for any zip), so a file that only the start commit holds does not refuse the zip. Content that only an earlier commit held does not leave with it. The `run.completed` detail says that the history was flattened and names the base, the new commit and the SHA-256 of its bundle; when the commits it was judged over held a merge commit, it also says that the new commit keeps none of the merge's ancestry (for a follow-up those commits can include an earlier run's). The zip's `EVIDENCE.md` has a section "Flattened history" that names the head whose tree it holds and the commit the export was judged from, or says that it was judged from the empty tree, and whether `repo.bundle` holds that commit: a zip of a zip-only run holds one root commit and not the base. For a follow-up the commit it was judged from can be the one an earlier run started from, which can differ from the Base row.
3. When the final tree still holds what the scan flagged, in the same file or another, nothing is delivered. The blocked reason says that the repair attempt ran, and `ham pull <runId> --snapshot` downloads the work; the run's snapshots keep the original commits.

A run gets one attempt. Switch the attempt off with `ham config set run.secret_repair off`: such a run then ends blocked at once, with the reason that names the findings. `ham continue <runId> '<prompt>'` on a run refused for secrets alone is delivered the same flattened way. A repository cannot add an allowlist or a rule, and `gitleaks:allow` comments are ignored: nothing the scan flags is delivered. That holds for the text that leaves beside the code too: before a pull request is opened, its description and comments are scanned with the same gitleaks and rules, and so are the zip's `EVIDENCE.md` as written and every file under its `evidence/` folder (among them `evidence/direct.json` and the test report `evidence/test-report.json`). A finding there does not stop the delivery: the code passed the check, so the pull request and the zip are delivered. The harness leaves the flagged text out (a quoted message whole, another line alone, a field of a record) and puts a sentence in its place that names the rule, the field and the line, never the value, and says where the text stays: an engine message stays in the run's events, and other text, such as a test step's output, stays in the run's record in the stage's bucket. The `run.completed` detail on the run card then says how many places were left out and in which fields, and asks you to rotate a credential if one was real. A pull request description that the sentence makes too long for CodeCommit is cut at a line, and the rest is posted as the first comments. A text that the scan still flags after the sentence is not tried again: such a pull request text means no pull request is opened (the zip is still made), and such a zip text means no zip is made. If the scan cannot run, nothing is delivered. The scan finds what its rules match; a value it does not recognize is not flagged. The two allowlists have limits: an API operation name is allowed only under a name without a credential word such as `password`, `passwd`, `passphrase`, `pwd`, `pass`, `pin`, `secret`, `token`, `key`, `credential`, `creds`, `auth`, `access`, `bearer`, `session`, `cookie`, `jwt`, `cert`, `private`, `sig`, `otp`, `salt`, `hash` or `refresh`, and only under a name that does not end in `a`, `c` or `k`: a passphrase of that shape under such a name, `API_PASS`, `apiSession`, `API_SK` or `API_MFA` among them, is still flagged, and so is an API name under a name that merely holds some of those letters, such as `cloudwatch`, `IAM` or `KINESIS`, or that holds `re` anywhere, which keeps `refresh` out and also judges service names such as `REDSHIFT_API`, `REKOGNITION_API`, `RESOURCE_API` or `REQUEST_API`. Two words and one shape do not turn a name away: `seed` and `nonce`, since turning them away would also turn away service names such as `STS_API`, `CE_API` or `route53_api`, and a credential word split by `_` or a digit, such as `API_PA_SS` or `API_P4SS`. A cursor is allowed only in a test file (a file under a folder named `tests`, `test`, `__tests__` or `spec`, or named `*_test.*`, `test_*.*`, `*.test.*` or `*.spec.*`), so a cursor in product code is still flagged. A pull request description or `EVIDENCE.md` that quotes a test's cursor is no test file either: the harness replaces that text with its sentence, and the delivery goes on. An API operation name is allowed only on a line that holds nothing but its assignment, so a typed declaration such as `private static final String EC2_API = ...` and a line with a comment after the value are still flagged; a file with CRLF line ends is read like one with LF ends. A model id written beside a key name, such as `apiModelId`, can look like a key to the scan; describe such a value in your own notes instead of pasting it.

### Where your data goes

A run uses AWS services in the stage's AWS account, the account the stage is deployed in, and in its Region, `us-east-1` or `us-west-2`. The list below says what each service holds, where, for how long, and what changes it. Teardown (`./setup.sh --teardown`) deletes the stage's bucket, tables and log groups, and with them everything below that says "until the stage is removed".

- **Amazon Bedrock: the model calls.** The engine sends Bedrock your prompt, your rules, the files it reads, the output of its tools and its own conversation, signed with the session's short-lived credentials. A call on a `us.` inference profile is processed in a US Region; the worker reaches Bedrock in the Regions named under [Accounts and Regions](../README.md#accounts-and-regions). A call on a `global.` profile may be processed in any supported commercial Region worldwide: the default Claude Sonnet 5.5 and Claude Fable 5.2 use one, and so does the alternate route of every `us.` model except GLM 5.3, which has none: the first route failover moves a run to (see [When the model provider fails](#when-the-model-provider-fails)). No setting keeps every call of a run in the US today: a run on a `us.` model can move to a `global.` route. Bedrock applies your account's Bedrock data retention mode to these calls. A model that needs provider data sharing (Claude Fable 5.2) runs only in a mode that lets it run and only for a run that agrees (`run.provider_sharing` on, `--provider-sharing on`, or `y` in the terminal app), which is your agreement that its prompts and answers go to the model's provider, which may keep them up to 30 days for safety monitoring. When a run agrees, `ham` keeps a mode of `provider_data_share` or `aws_review` as it is. When the mode is `default` or `inherit` and your credentials belong to the stage's account, `ham` switches the account's Bedrock data retention mode in the stage's Region to `provider_data_share` before such a run, with your credentials. That covers every Bedrock call of the account in that Region, other runs and other programs included, and stays after the run: `ham` never sets it back. `aws bedrock put-account-data-retention --region <region> --mode <earlier mode>` sets it back, and the line `ham` prints after the switch names that command with the earlier mode; see [Models that need provider data sharing](#models-that-need-provider-data-sharing). When your credentials belong to another account or `ham` cannot tell which, when the read of the mode is denied or fails, and for any other mode, `ham` switches nothing: the run starts with one line that says why, and Bedrock refuses the model if the mode does not let it run. A switch that is denied or refused, or after which the mode does not read back as one that lets the model run, stops the start.
- **Claude Haiku 5.5: the utility model.** On Bedrock, in the stage's account, it gets an excerpt of your prompt (at most the first 2,000 and the last 1,000 characters, with known credential shapes hidden) and a short list of your own tags, to name and tag the run, and with prompt help a prompt of at most 2,000 characters when you press Ctrl-S on the New run screen. It never sees your rules, your files or the conversation. A stage in `us-west-2` runs with the utility model off, so it gets nothing from that stage. `run.prompt_help` turns its prompt help off for you, and the operator's `HAMH_UTILITY_PURPOSES` turns jobs off for the stage; see [The model that names runs](#the-model-that-names-runs).
- **Amazon S3: the stage's bucket.** It holds the run's start request with your prompt and rules, the repository the run started from, the copies of the work, the session bundles, the zip, the stored conversation and the research items. It is encrypted with the stage's KMS key. The newest copy of the work, the zip and the stored conversation stay until the stage is removed; a replaced copy, and every other replaced object, stays 30 days. A file you attach with `--attach` that fits in the start request travels inside it, is stored with it and stays until the stage is removed. A file too large for the request, which `ham` uploads to the bucket, is deleted when the run ends unless `--keep-uploads` or `run.keep_uploads` is on, and its bytes stay 30 more days as a replaced version. A `--s3-only` run starts from an empty repository and delivers only to this bucket.
- **Amazon DynamoDB: the run records.** The stage's run table holds the run, your prompt and your answers, the events, and the search items of your runs, each with a search body of at most 32 KiB: the prompt, your answers and the start and end of the conversation. They stay until the stage is removed, and point-in-time recovery keeps item copies for 35 days. The research table holds the research route's counters and stored answers, each with an expiry; counters and repository jobs go after 14 days.
- **CloudWatch Logs: the logs.** The stage's functions, sessions, firewall and builds write logs; the session's credentials, nonce and package token become `<redacted>` before they leave the session. The log groups that the stage's stacks create keep records for 30 days, or the days of the operator's `HAMH_LOG_RETENTION_DAYS`; the AgentCore service creates the session log groups itself, and their retention is not set by the stage. Bedrock invocation logging, which records the text of model calls, is turned on by the deploy only when the account entry's `invocationLogging` is `enable-and-restore` and the account had none; with `read-only`, the default, the deploy never writes that setting.
- **AWS CodeCommit: your repository.** A run with `--repo cc:<name>` copies the repository into the bucket at its start and opens its pull request there. `./setup.sh --teardown` deletes no CodeCommit repository: the repositories the stage may use (by default those named `hamh-e2e-*`) stay.
- **Web research: a search provider.** With research on, the engine's searches, page reads and repository downloads go through the stage's research route. A stage with no Tavily key searches through AgentCore Web Search, a service of AWS: it gets the search query alone, at most 200 characters, page reads are off, and the stage keeps the titles and addresses of the results. When the stage owner stored a Tavily key, queries and the addresses of pages to fetch go to Tavily, a web search service outside AWS. `ham-research repo` downloads public GitHub repositories from github.com with either provider. Treat your search text as public. `--no-research` (or `ham config set research.enabled off`) keeps a run off the web, and the operator returns a stage to AgentCore Web Search with `python3 scripts/research-key-put.py --stage direct --clear`; see [`--research`: request research](#--research-request-research).
- **Packages and advisories.** The package proxy fetches Python, npm and Maven packages through the stage's CodeArtifact, whose upstreams are the public registries, and Go modules from the stage's own module store. The firewall also allows `api.osv.dev`, the vulnerability database. A request to these names a package, not your code.
- **Nothing to an engine's vendor.** The engines run pinned, with telemetry off, and the firewall drops every host outside its list, the engine vendors' `*.cline.bot`, `opencode.ai` and `models.dev` among them.


## Stopping a run and partial results

Cancel a run with:

```bash
ham cancel <runId>
```

`ham stop` is not a command. In the dashboard, press Esc, then `c`, then `c` again.

When Cline asks what to do, `ham finish <runId>` ends the run. You can also press Esc, then `f` twice. Finish keeps the original stop label. It adds "You chose to finish." to the detail. A cancel that the run's session answers gives the label "Cline stopped: you stopped the run". That holds too when the cancel arrives while Cline works on by itself after a prompt it has answered, for example right after you sent a message. A cancel that arrives after Cline has ended its work changes no label: the run keeps Cline's outcome. It ends the run sooner: no review round and no further session follow.

On a direct run, cancellation keeps the work. The service records the cancel on the run at once, and the record stands whatever the run's session does. From then on the run starts no further session. It delivers the work that exists and ends `complete`.

After the line `run <runId> active`, `ham cancel` prints what the service recorded. There are three forms.

- The run has a session that the service has not ended. The session is asked to stop, and Cline stops within about 10 seconds. If the session does not answer, the service calls it lost when it has received no heartbeat from it for 600 seconds, and it then delivers the files it read back from the session's storage when its checks leave no doubt, and otherwise the last saved copy, if the run saved one. `ham cancel` names that time as the latest time. It is no promise of when the run ends.
- The run has no session that answers. The service starts no further session and delivers the files it read back from the session's storage when its checks leave no doubt, and otherwise the last saved copy, if the run saved one.
- The run is already delivering what exists. The delivery goes on.

Every form names the command that downloads the newest saved copy of the work, if the run saved one: `ham pull <runId> --snapshot`. The form of a run that has no session that answers ends with one more sentence: `ham cancel <runId> --discard` ends the run now and delivers nothing. A cancel removes no copy. A run saves a copy only after a file changed or the engine made a commit, so a run that you cancel in its first minutes may have none yet.

When no session answered the cancel, the label says that the harness ended the run, and its reason says when you stopped it. When the run had saved no copy, there is nothing to deliver: the run ends `blocked`, and the reason says that you stopped the run and that no copy of its work had been saved.

`ham watch` prints one line when the cancel is recorded, and the line ends with the command that downloads the newest saved copy. The conversation of the run screen shows the same line. After a cancel made with the dashboard's keys, the notice row under the message box shows the start of that line; a terminal cuts the row at its width. `ham runs` shows `cancel recorded` after the phase while the run is active. `ham cancel --json` carries the record as `cancel`, and `ham watch --json` carries its time as `cancelRequestedAt`, also in the last object after the run ended, for a cancel during delivery too. A second `ham cancel` keeps the time of the first.

`ham cancel <runId> --discard` discards the run. It stops the run now and delivers nothing, and the run becomes `cleared`. The copies the run saved stay, and `ham pull <runId> --snapshot` downloads the newest one. Use it for a run that says `cancel recorded` and does not end.

If cancellation fails, you may retry the command.

A run whose first session has not started has no work to keep. Neither has a run that is `blocked`, `usage_limited` or `budget_limited`. Cancellation then marks the run `cleared` and stops its workflow. `ham cancel` itself exits 0, because the stage accepted the cancellation. A start command or `ham watch` that follows the run ends with exit 15, the code of a cleared run.

After `run <runId> cleared`, `ham cancel` prints one more line about the run's work. It asks the stage whether the run saved a copy. For a run that never started it says: "The run saved no copy of its work, so there is nothing to download." For a run with a copy it names the command and the time of the copy: "ham pull <runId> --snapshot downloads the copy of its work saved at <time>." When the stage cannot be asked, the line promises nothing: "If the run saved a copy of its work, ham pull <runId> --snapshot downloads it."

Without `--discard`, `ham` never asks to throw the work away.

An already finished run returns:

```text
HTTP 409: run <runId> is complete; it cannot change (run-finished)
```

A direct run has one zip and no separate "partial" zip. Early stops produce the normal zip from saved state. A stop with "it ended its turn without changing a file" delivers the unchanged repository and opens no pull request.

Early stops include cancellation, silence limits and time limits. They also include mistake limits, provider errors and lost sessions.

The service uses the final commit when the session can write it. Otherwise, it delivers the last saved snapshot. The detail and the pull request text then say that the work is the last saved snapshot, with the time it was taken. The service writes that time in UTC. A saved copy holds each file as it stood when the copy was made, so a file can be in the middle of an edit. The detail then says how many files of the delivered copy differ from the engine's last commit and names the first of them, and `EVIDENCE.md` in the zip lists them under "The delivered copy", each with whether it was changed, added or removed. The count is every file; the card names as many as its detail has room for, and `EVIDENCE.md` at most 100. When the engine made no commit, both say so and compare with the commit the run started from. The files an earlier session left uncommitted at its end are named too, because the harness saved them as a copy. `EVIDENCE.md` records the stop in its Outcome row. The pull request description also records it.

Snapshots happen every 15 seconds by default, only when files changed or the engine's `HEAD` moved to another commit. A snapshot after a tool call comes no sooner than 15 seconds after the last one. A session's first snapshot can come at the end of its first tool call; after it, under the default timer, the snapshots keep the 15-second timer, and a tool call brings the next snapshot forward only when you lengthened the timer. A lost session can lose up to about 15 seconds of file changes (the interval of `run.copy_every_seconds` or `run.copy_every_minutes` when one of them is set) plus the time one copy takes, or more for a repository whose copies take long or while the run says that a copy is late or could not be saved. A session that sends no heartbeat for 600 seconds is lost: the service starts a new session, and the run goes on. The new session starts from the files the service read back from the lost session's own storage when its checks leave no doubt, and from the last saved copy of the work otherwise.

Without any saved state, the run ends `blocked` with no zip.
## Limits

| Limit | Value | What happens |
| --- | --- | --- |
| Request size | The prompt, rules, skills, attachments and the two prompt files together: at most 6,225,920 bytes, as the service receives them. The service takes 6 MiB per request (the AWS Lambda limit for a synchronous call) and keeps 64 KiB of that for headers. A quote, a backslash or a line break in the text counts twice. An attached file that is not text counts about a third more (base64). | `ham` uploads an attached file that does not fit (see "Uploaded files"). A request that is still over the limit is refused by `ham` before sending, and the service refuses it with `HTTP 413 payload-too-large`. The message names the limit, the largest part and, for files, the largest file. A larger read-only input in an allowed CodeCommit repository reaches a run with `--read`, which the request carries by name only. |
| Uploaded files | A file of `--attach` that does not fit in the request: at most 5,368,709,120 bytes each, the most S3 stores from one upload. Together they must fit on the session's disk with the disk's low-room mark left free. | `ham` refuses a larger file before it reads it, and puts the others into the run's input before the run starts. A set that does not fit on the disk stops the run before the engine starts and names the sizes; `--compute instances` gives a larger disk. Each file is checked against its size and SHA-256 and placed read-only beside the attachments, outside the work tree. Nothing of it is delivered. |
| Silence | 900 s with no output from Cline, or the run's own limit from `run.silence_minutes` or `--silence-minutes` | Cline stops. Label: “no output for the silence limit”. Saved work is delivered. |
| Run time | Up to 27,900 s (7 h 45 min) per prompt. VM: at most 28,800 s (8 h). Whole run: 24 h by default, set with `run.max_run_hours` or `--max-run-hours`, 1 to 720 h. Whole workflow: 2,628,000 s. | At the deadline of a session, a run with time left continues in a new session. When the run has used its total time, Cline stops, the run is `paused` and the saved work is delivered. Label: “the run reached its time limit”. |
| Lost session | 600 s without a heartbeat; 3 lost sessions in a row, or 1 whose storage was read back at or above 90 percent of the workspace stop mark | A session that sends no heartbeat for 600 seconds is lost: the service starts a new session, and the run goes on. The new session starts from the files the service read back from the lost session's own storage when its checks leave no doubt, and from the last saved copy of the work otherwise. A session that starts from the saved copy lacks the file changes after that copy. After 3 lost sessions in a row the run ends `stalled`, and the service delivers the files it read back when it chose them, and the last saved copy otherwise. Files the service read back and did not use stay in the stage's bucket: `ham pull <runId> --read-back <n>` downloads them. After a lost session whose storage the service read back at or above 90 percent of the workspace stop mark, no new session starts and the run ends the same way: a new session would start from the same files. |
| Containers in the session | Testcontainers works with the one image postgres:16 | The session's Docker is a Podman socket (`DOCKER_HOST`) with the one image postgres:16 and no registry. A Testcontainers test works only with `PostgreSQLContainer("postgres:16")`. Any other image fails at once unless the repository delivers it, and docker compose is not installed. A linux/arm64 image that the repository names in .ham/toolchains runs in a `microvm` session after `ham-containers import` (see "Browser and screenshot checks in a container"); an Instances session has no container runtime. |
| Languages in the session | Python 3.12, uv, Node 24 with npm and pnpm, ripgrep, Go 1.27.1, Amazon Corretto 21, Maven 3.9.16, RabbitMQ 3.13.7, PostgreSQL 16, MariaDB 11.4, Valkey 9 and mailpit, and the shell tools `diff`, `patch` and `jq` and the `pip` command | Go and Java projects build and test here. There is no Gradle or golangci-lint. uv finds only Python 3.12 and cannot download another: a repository whose `.python-version` names another version runs uv with `--python 3.12` when its `requires-python` admits 3.12 (say so in your rules, for example `Run uv with --python 3.12.`), and its tests then run on 3.12; when `requires-python` excludes 3.12, its tests cannot run here. |
| Checks a session cannot run | In both kinds of session `cargo llvm-cov` (Rust coverage), `checkov` and `sudo` are not installed, and no container registry or release host can be reached. In an `instances` session the engine runs as the user nobody (`id -u` prints 65534): programs that refuse root, `ham-services postgres` and SysV shared memory (`ipcmk`) work, and `docker` has no socket (a repository with a container signal is kept off this machine; see `run.container_signals`). No user namespace can be made there (`unshare -U true` answers "Operation not permitted"), and its Landlock sandbox refuses mounts, so bubblewrap (`bwrap`), which is installed in both kinds of session, cannot start there: a check that needs a sandbox of its own, such as bubblewrap, is a NOT RUN line in an `instances` session; send it to a machine that can run it. Its sandbox lets the engine open only the run's folders (the checkout, its home and temp folders), `/tmp`, `/var/tmp`, `/dev/shm`, system folders such as `/usr`, `/bin`, `/lib`, `/proc` and `/sys`, and named files and folders inside `/etc` and named device files inside `/dev`. A program that opens or lists `/`, `/etc`, `/home` or any other folder gets `Permission denied` (Python: `PermissionError: [Errno 13] Permission denied: '/'`), at the base commit as well, so a repository's unchanged tests that walk from `/` fail there. The sandbox keeps the harness's own files out of the engine's reach, and no setting of an `instances` session opens `/`. A `microvm` session runs as `agent` (`id -u` prints 901), where Docker, `ham-services postgres` and shared memory work and `/` can be listed. | A scanner that pulls a container image or downloads a pinned release fails. Cline writes a NOT RUN line in its last message for each check it could not run, with the command and its message, runs every other check, and does not change the code to get around the limit; the default rules (`ham rules init`) say so. A test that fails at the base because of the session can fail for a new reason with Cline's change, even when the failing test names match. The default rules ask Cline to compare the first error line of each failing test as well as its name, and to read every error that differs, such as a missing module. The clean-checkout test report runs the delivered commit only, so it shows such a test as failed and does not say that it fails at the base. Choose `--compute microvm` for a repository whose tests open `/`. |
| Rust in the session | The Rust toolchain 1.98.1 with cargo, clippy, rustfmt and nextest, and the gcc that links Rust programs | A Rust repository builds and tests here. Crates come through the package proxy from CodeArtifact. |
| Packages | Loopback proxy. pip, uv, npm and Maven paths go to the stage's CodeArtifact repository. Go paths go to the stage's Go module store, an S3 bucket the operator fills. | The proxy adds the CodeArtifact token and none for Go. A module that is not in the store is not available. For the npm CLI, the session writes public registry links (`https://registry.npmjs.org/...`) into the `resolved` fields of `package-lock.json`. pnpm writes no URL into `pnpm-lock.yaml`. A project that uses `uv.lock` or `yarn.lock` can have session addresses written into that file. A `uv.lock` made outside the session can name PyPI's file host, which the session cannot reach, so `uv sync --frozen` times out: install the locked set with `uv export --frozen --no-emit-project --format requirements-txt -o "$TMPDIR/req.txt"` (with the `--extra` and `--group` options of the repository's own install), then `uv pip install --require-hashes -r "$TMPDIR/req.txt"` and `uv pip install --no-deps -e .`, both into the same Python 3.12 environment. Make that environment first with `uv venv --python 3.12` (it makes `.venv`, which `uv pip install` then finds; `--python .venv/bin/python` names it too): without one, `uv pip install` stops with no virtual environment found. |
| Network | Amazon Bedrock, `api.osv.dev` and package installs through the proxy | All other hosts are blocked. A file your tests need from another host, such as a data set: download it yourself and send it with `--attach` (see "A file your tests need from a host the run cannot reach"). |
| Processor | aarch64 (64-bit ARM) in both kinds of session | An x86-64 binary does not run. The default rules tell Cline to pick aarch64 or architecture-neutral downloads. |
| Browser | None in the session | No browser is installed. The default rules tell Cline to install none, to use tests with stand-ins and to report a check that needs a real browser as NOT RUN. A browser check runs in a `microvm` session inside a pinned linux/arm64 image that the repository delivers as a toolchain (see "Browser and screenshot checks in a container"). |
| Session machine | `microvm`, the default: 2 vCPU, about 8 GB of memory and a root volume of about 8.8 GB that holds the tools, `/tmp` and the engine's own files, measured by a probe on a copy of the stage's runtime; the checkout sits on session storage of 1 GiB. `instances`: an `m7g.4xlarge` or `m6g.4xlarge` machine with 16 vCPU and 64 GiB of memory, 100 GiB free on the root disk and a workspace volume of 150 GiB, the stage's defaults. | A project whose build or tests need more memory or disk than a `microvm` session has runs with `--compute instances` on a stage with the Instances part. The operator changes that machine with the stage settings `HAMH_INSTANCES_TYPES`, `HAMH_INSTANCES_ROOT_FREE_GIB` and `HAMH_INSTANCES_WORKSPACE_GIB`. |
| Git hosts | CodeCommit only | GitHub and GitLab delivery are not supported. Use `--s3-only`, or pull and clone. |
| Other repositories | Read-only copies with `--read` | A run changes and delivers one repository. `--read cc:<name>[@<branch>]` adds a read-only copy of another allowed CodeCommit repository of the stage, outside the work tree. Nothing of it is delivered. A copy is not part of the request: the service makes it within 900 s and 10,240 MB of scratch space. Each copy is stored as one object of at most 5 GB, and the fetched repository and its bundle share that scratch space. See "`--read cc:<name>[@<branch>]`: read other repositories". |
| Other branches of the run's repository | Up to 8 with `--fetch-branch` | `--fetch-branch <branch>` puts a branch of the `--repo` repository in the run's clone as `origin/<branch>`, with its history, before the engine starts. A branch the repository lacks blocks the run. Only what the engine merges into its own branch is delivered. `git fetch origin` in a run reaches no repository and says so. See "`--fetch-branch <branch>`: bring in other branches of the run's repository". |
| Provider failover | Resumes, then switches route or model, then waits | The harness resumes the same model up to three times after a Bedrock error, then switches to other routes, and when every route is down it waits and probes. See "When the model provider fails". |
| Questions per run | At most 3 | A fourth stop ends the run with the original label. |
| Fresh sessions | The harness starts 1 on its own. You may ask for 3. | A fourth request is refused with the reason "limit". |
| Answer window | 30 minutes from the terminal app, 0 from scripts. `--input-wait` takes 0 to 43200 minutes. | The window lasts up to the wait you set. It ends at least 15 minutes before the run's time limit. No question opens when the run has less than 5 minutes of life left after that margin. A wait of 1 minute is honoured. |
| Text of an answer or a message | At most 262,144 bytes (256 KiB). A run takes at most 4 MiB of message text in all. | The text is refused or, past the run's total, the message is refused with `run-limit`. |
| Copy to the clipboard | At most 64 KiB | A longer text is refused whole and never cut; `/export` keeps it. `ui.copy_limit_kib` changes the limit; the settings table names its range. |
| Changed file in a delivered run | At most 2 GB, the most CodeCommit takes over git | A larger file blocks the run's delivery. The bundle limit of 2 GiB applies as well. |
| Research | A search asks for up to 20 results and 300 domains. A fetch names up to 20 addresses. The prompt names up to 150 web addresses. | A request above the limit of the search provider in use is refused by that provider. |
| Stop digest | At most 256 KiB per stop, in S3 | An operator reads it. `ham` does not download it. |
| GPT-6 Astra | Blank tool argument names | GPT-6 Astra can return a tool call with a blank argument name. Bedrock refuses a blank key when it replays the conversation. The Cline build that the stage runs drops blank keys from replayed Bedrock tool inputs. A replay that Bedrock still refuses ends the run with “Cline stopped: the model provider failed” and a Bedrock error about the replayed conversation. |
| Smoke records | `ham doctor` states their age | Doctor states the age of the newest record in the model list and passes. It prints `WARN catalog` and exits 0 only when you add `--catalog-max-age <hours>` and the record is older. |
| Engines | Cline and OpenCode | A run uses one engine chosen at its start. |
| Rules | See the Rules table. | See the Rules table. |

`api.osv.dev` is the allowed vulnerability database.

Package installs use the loopback proxy.

A provider call can time out while a model is silent for a long time. The harness waits and resumes the work up to three times, and then it may switch routes. See "When the model provider fails".

Cline's own behaviour is unchanged. There is no nudge by default. The harness sets neither Plan nor Act mode. Sub-agents are on (see "Does a run use several agents?"). All tool calls are auto-approved.

A run uses one Cline session. By default Cline's goal plugin sends follow-up prompts inside that session (see "The goal loop"); with `--goal off` the run sends only your one prompt.

**A stopped session.** If something outside the run stops its session, the files Cline wrote stay unchanged on the session's storage and Cline's conversation is gone. The worker of a stopped session tells the service that it is being ended, and the service then does not wait for the heartbeat to stop; when that word does not arrive, the rule of the missed heartbeat decides. A session that sends no heartbeat for 600 seconds is lost: the service starts a new session, and the run goes on. The new session starts from the files the service read back from the lost session's own storage when its checks leave no doubt, and from the last saved copy of the work otherwise. A session that starts from the saved copy lacks the file changes after that copy. The copy can lack up to about 15 seconds of file changes (the interval of `run.copy_every_seconds` or `run.copy_every_minutes` when one of them is set) plus the time one copy takes, or more for a repository whose copies take long or while the run says that a copy is late or could not be saved. Files the service read back and did not use stay in the stage's bucket: `ham pull <runId> --read-back <n>` downloads them. After 3 lost sessions in a row the run ends `stalled`, and the service delivers the files it read back when it chose them, and the last saved copy otherwise. It ends the same way after one lost session whose storage the service read back nearly full (see "Your work is kept"). The outcome is then "Cline stopped: the session was lost", and the detail and the pull request text name what was delivered: the last saved snapshot with the time it was taken, or the files read back from the session's storage. A run that ends with nothing saved ends `blocked` and delivers no zip. `ham` then exits 12.
## Troubleshooting

Find your symptom below, then follow the fix in that row.

### Setup and sign-in

| Symptom | Cause | Fix |
| --- | --- | --- |
| `--yes does not accept the costs of a full setup` (exit 4) | Cost acknowledgement is missing. No resources are created. | Add `--acknowledge-costs`. |
| `--yes does not confirm a teardown` (exit 4) | Teardown acknowledgement is missing. No resources are deleted. | Add `--acknowledge-teardown` and `--account-id <account id>`. |
| `--yes --acknowledge-teardown deletes without a question, so it needs --account-id <your 12-digit account id> to be sure of the account` (exit 4) | The account id is missing. Teardown reads and deletes nothing. | Add the 12-digit id of the account you mean: `--account-id <account id>`. |
| `your clone has changes that are not committed, so what is built would differ from what you see` (exit 7) | Your clone has uncommitted changes. Nothing is changed. | Commit or stash your changes. Run setup again. |
| `this folder is not a git clone of the repository, so there is no commit to pin and build` (exit 1) | Full setup needs a git clone to record the commit it builds. | Run full setup from a git clone. A zip download supports `--client-only` with a client you already have through `--from`. |
| `account mismatch: --account-id names <id>, but your credentials are for account <id>` (exit 7) | Your credentials belong to a different account. | Use credentials for the account you name, or correct `--account-id`. |
| `the stage direct in account <id> is being changed right now` (exit 7) | Another operation is changing the stage. | Wait until it ends. Run setup again. Use `./setup.sh --status` to see the state. |
| `the stack hamh-<stage>-runtimes is UPDATE_ROLLBACK_FAILED and its rollback cannot go on yet: version <n> of the runtime <id> is still UPDATING ...` (exit 7) | An earlier update left the stage's runtimes stack unable to roll back, and the runtime version that blocked the rollback has not settled yet. `./setup.sh --update` recovers such a stack itself (issue 1343): it waits while the version is UPDATING, runs `continue-update-rollback` once and goes on with the update. Nothing was changed. | Wait until that version leaves UPDATING. Run `./setup.sh --update` again. |
| `the stack hamh-<stage>-runtimes is UPDATE_ROLLBACK_FAILED again after continue-update-rollback: the rollback of <resource> (<type>) failed: <reason>` (exit 5) | The recovery ran and CloudFormation could not finish the rollback. | Look at the named resource in the CloudFormation console and fix what its reason names. Run `./setup.sh --update` again. |
| `the stack hamh-setup-runner is still <status>` or interrupted setup (exit 6) | An operation remains in progress. | Run `./setup.sh` again. It attaches to the build it started. |
| `scripts/deploy.sh failed (exit <n>)` or a failed build phase (exit 5) | A deploy or build phase fails. | Read the run log in the receipt folder `~/.config/ham/setup/<account>/<region>/logs/`. Fix the cause. Run the command the message names again: `./setup.sh --full` after a first setup, `./setup.sh --update` after an update (with `--build-on local` on the local route). Finished phases are skipped when their work remains in the account. |
| `the update is stopped: <n> running run(s) ... pin the worker runtime` or `DEPLOY-REFUSED reason=guard wait=yes` (exit 7) | Active runs block the update. The stage is unchanged. No runner was installed, or setup removes the runner it installed. The lines `deploy: run <id> ...` before the refusal say what a new worker runtime version would do to each running run's pin; they are in the run log in the receipt folder `~/.config/ham/setup/<account>/<region>/logs/`, and `scripts/deploy.sh` prints them on screen. | Wait until the runs end or cancel them with `ham cancel <runId>`. Run `./setup.sh --update` again. |
| `The stage is unchanged.` (exit 5 or 7) | The deploy refused before it changed anything. Setup removed the runner it installed and released the deploy lock. | Do what the line after it says. Exit 7 means that waiting cures it. Then run `./setup.sh --update` again. |
| An update that names the holder, start time, commit and route of the deploy lock (exit 7) | Another deploy of the stage holds the deploy lock, or your own earlier setup does. Nothing is changed. | Wait until it ends. When the message names `git checkout <commit>`, run it and then `./setup.sh --update` to attach to that build. |
| An update that shows two commits and names `git pull` (exit 7) | The stage runs a newer commit than your clone. Nothing is changed. | Run `git pull`, or name the older commit with `--revision <commit>` to deploy it on purpose. |
| An update that says the stage's commit `is not in this clone` (exit 7) | The stage runs a commit that your clone cannot place, and its `VERSION` does not show your clone to be newer: it is higher, the same or not readable. Nothing is changed. | When the message says that the stage runs a later release than your clone, make a new clone of the repository, or run `git pull` in a clone that has the current history, then run `./setup.sh --update` again. Otherwise name your commit with `--revision <commit>` to deploy it on purpose; a new clone helps only when your clone is old or shallow. A lower recorded `VERSION` goes ahead without this stop. |
| `operator: <old> -> <new>` in the plan (exit 7) | Another identity runs the update. Nothing is changed. | Run it as the recorded operator, or add `--change-operator` to make your identity the operator. |
| `DEPLOY-REFUSED reason=consent` (exit 5 from setup; exit 3 from the deploy) | A change would replace resources, delete data or remove something, with no exported value that asks for it: the stage's settings record holds a value the stage does not run, or the release builds the Instances capacity provider in another shape. A new default alone does not stop an update; the update keeps the stage's value. The stage is unchanged. | Export one of the values the line names, then run `./setup.sh --update` again. The line offers the record value when present, the live value and `default`, but leaves out exports that give the same value as one already named. |
| `the update cannot tell whether you asked for this release's default of HAMH_<NAME>` (exit 7) | The stage's settings record is of an update that did not finish, written by an earlier release, and does not say whether that update was given `HAMH_<NAME>=default`. Taking the default would replace the machines of the Instances part. Nothing is changed. | Export one of the values the message names, then run `./setup.sh --update` again. |
| `the stage already runs this commit` or `the stage already runs this source tree` | The update only gets the client. The second sentence names the commit the stage records: another commit than yours, with the same source tree. | Nothing to fix. Add `--force-deploy` to deploy anyway. |
| `endpoint mismatch`, `source mismatch` or `configuration mismatch` (exit 7) | The result in your bucket fails a consistency check. Nothing is installed. | Run setup again. |
| `RETAINED` lines after `--teardown` (exit 9 when nothing else is left, otherwise 8) | AgentCore holds network interfaces for up to 8 hours after runtime deletion. The network resources they hold remain. | Wait for AWS to release the interfaces. Run the command the output prints, `./setup.sh --teardown` with your options, to remove the retained network resources. `--network-wait-minutes full` makes teardown wait for the release in the same run. |
| `LEFT: ...` or `TEARDOWN-INVENTORY INCOMPLETE` (exit 8) | A stage resource remains, a step fails, or a read of the account fails. The lines above the result name the resource or the failure. | Read those lines, fix the cause or wait, and run `./setup.sh --teardown` again. |
| `invalid or cannot be assumed` in a `could not delete the stack` line (exit 8) | The execution role that CloudFormation stored with the stack is missing or cannot be assumed. | Run the command teardown prints: `aws cloudformation delete-stack --stack-name <stack name> --role-arn <ARN of a role that CloudFormation can assume>`. |
| `STACKS LEFT: <n> stack(s) of stage direct could not be deleted` (exit 8) | A stack stays. Its line gives the reason: a bucket or repository could not be emptied, another stack still imports it, or CloudFormation refused the delete. | Read the reason, fix it, and run `./setup.sh --teardown` again. The run continues from what the account shows. |
| `The Go module store permits object deletion by the setup identity` | You run teardown as an identity that the bucket policy of the Go module store does not name. That bucket and the `packages` stack stay. | Run `./setup.sh --teardown` as the identity named in the message. |
| `a setup is running: build <id> is in progress`, `a setup is still installing: its build <id> has succeeded, and it has not removed its runner and given back the deploy lock of stage <stage> yet`, `a setup holds the deploy lock of stage <stage> and is about to start its build`, `a stack change is in progress` or `the stack <name> is REVIEW_IN_PROGRESS and holds resources (counted: <n>)` (exit 7) | A build recorded in the lock is in progress, a recorded build has succeeded and a setup still renews the lock, the lock records no build and is younger than 30 minutes, a stack of the stage is changing, or a stack of the stage or the runner stack in `REVIEW_IN_PROGRESS` holds a resource. The still-installing message is followed by a `Holder:` line. `./setup.sh --teardown` stops with exit 7 and deletes nothing. | Wait until it ends. For a setup that is still installing, wait for that setup to end, or for 30 minutes if no setup is running. Run `./setup.sh --teardown` again. For a stack in `REVIEW_IN_PROGRESS` that holds a resource, look at the stack in the CloudFormation console and run `./setup.sh --teardown` again when the stack has settled or is deleted. |
| `DEPLOY-REFUSED reason=caller` naming the expected identity | The deploy engine accepts only the operator identity in the account file and the setup runner's role. | Sign in as the expected identity, or run setup again as the identity you want to operate the stage. |
| `ham: This stage is being updated, so it starts no new runs. Try again in a few minutes.` | An update closes the stage. You see this on a retry or resume, or when a new run or follow-up does not ask to wait for the update (an older `ham`, or `run.wait_for_stage_update` off). Your request started no run. Runs that are active go on, and every command that does not start a run works. | Try again in a few minutes. An earlier `ham` shows the same sentence inside a longer line that starts with `HTTP 409`. |
| `ham: No stage URL is set.` | The config file has no endpoint. The message ends with the path of the config file. | Ask the operator for the stage endpoint. Run `ham config set api_endpoint <url>`. |
| `the stage address does not resolve (<host>)` from a command, or `cannot list runs: the stage address does not resolve` on the Runs screen | The stage may have been removed or replaced, so the host in `api_endpoint` no longer exists. A computer with no network connection shows the same words. | Run `./setup.sh --status` to see the current endpoint. Run `ham config set api_endpoint <url>` to set it. |
| `ham makes no network calls for credentials: use a credential_process profile, an SSO or assume-role profile (ham asks the AWS CLI, version 2.9.0 or later), static keys or the AWS_* environment variables` | The profile has none of the four kinds of settings. `ham` found no credentials in it. | Use a profile with static keys, `credential_process`, SSO settings, or `role_arn`. You can also use `AWS_*` variables. Then run `ham config set aws_profile <name>`. [Which stage, and how you get in](#which-stage-and-how-you-get-in) shows a profile of each kind. |
| `HTTP 403` from any command, or `FAIL identity` in `ham doctor` | Credentials expired, or the identity belongs to another AWS account. API Gateway supplies the exact message; only the stage's account principals get access. | Renew your credentials. For an SSO profile, run `aws sso login --profile NAME`. Ask the operator whether your identity belongs to the stage's account. |
| `Run: aws sso login --profile <name>` | Your IAM Identity Center sign-in has ended. | Run that command, then repeat the command that failed. |
| `the AWS CLI was not found` or `older than 2.9.0` | SSO and assume-role profiles are read through the AWS CLI. It must be version 2.9.0 or later. | [Install or upgrade the AWS CLI](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html). You can also set `HAMH_AWS_CLI` to a newer program's path. |
| `did not answer within 30 seconds` | The AWS CLI took longer than the 30 seconds `ham` allows. `ham` stopped it. | Run `aws sts get-caller-identity --profile <name>` in a terminal to see why. Sign in again if needed. Then retry. |
| `ham: config.toml: ...` or `unknown config key "<key>"; the keys are api_endpoint, region, aws_profile, default_repo, download_dir, default_model, input_wait_minutes, mouse, report_tests, run.goal, run.rules, run.skills, research.enabled, ui.notify, ui.bell, ui.mascot, run.report_command_minutes, run.stall_calls, run.stall_window_minutes, run.stall_min_calls, run.command_grace_minutes, run.final_message, run.lifecycle_flow, run.review_round, run.compute, run.stall_new_calls, run.cargo_no_debug_info, run.cargo_no_incremental, run.exclude_target_dir, run.outside_checkout_note, ui.deprecation_notices, ui.mascot_motion, run.max_run_hours, run.provider_sharing, default_backend, customer_content, ui.copy_limit_kib, run.max_interrupts, run.max_questions, run.max_fresh_sessions, research.max_file_mib, research.max_unpacked_mib, research.max_run_mib, run.container_signals, default_engine, update_source, run.copy_every_minutes, run.copy_every_seconds, run.delivery_note, run.recover_after_stop, ui.update_notice, run.remove_earlier_records, run.prompt_as_goal, run.prompt_help, run.memory_guard, run.memory_guard_floor_mib, run.memory_guard_every_ms, run.idle_timeout_retries, run.content_filter_switch, run.content_filter_lower_effort, run.content_filter_other_vendor, run.pr_into_base, run.wait_for_stage_update, run.keep_uploads, run.secret_repair, ui.signed_links, run.runway_ask_hours, run.same_ticket, run.watch_session, run.allowed_models, run.delivery_workflow_files, run.silence_minutes, engine.preview` | The file has an unknown key or bad TOML, or you typed the wrong key. `ham config set` never overwrites an unreadable file. | Fix ~/.config/ham/config.toml by hand. The thirteen top-level file keys use camelCase: apiEndpoint, region, awsProfile, defaultRepo, downloadDir, defaultModel, defaultEngine, inputWaitMinutes, mouse, reportTests, defaultBackend, customerContent and updateSource. The sixty table keys use the table name and a dot: run.goal, run.rules, run.skills, research.enabled, ui.notify, ui.bell, ui.mascot, run.report_command_minutes, run.stall_calls, run.stall_window_minutes, run.stall_min_calls, run.command_grace_minutes, run.final_message, run.lifecycle_flow, run.review_round, run.compute, run.stall_new_calls, run.cargo_no_debug_info, run.cargo_no_incremental, run.exclude_target_dir, run.outside_checkout_note, ui.deprecation_notices, ui.mascot_motion, run.max_run_hours, run.provider_sharing, ui.copy_limit_kib, run.max_interrupts, run.max_questions, run.max_fresh_sessions, research.max_file_mib, research.max_unpacked_mib, research.max_run_mib, run.container_signals, run.copy_every_minutes, run.copy_every_seconds, run.delivery_note, run.recover_after_stop, ui.update_notice, run.remove_earlier_records, run.prompt_as_goal, run.prompt_help, run.memory_guard, run.memory_guard_floor_mib, run.memory_guard_every_ms, run.idle_timeout_retries, run.content_filter_switch, run.content_filter_lower_effort, run.content_filter_other_vendor, run.pr_into_base, run.wait_for_stage_update, run.keep_uploads, run.secret_repair, ui.signed_links, run.runway_ask_hours, run.same_ticket, run.watch_session, run.allowed_models, run.delivery_workflow_files, run.silence_minutes and engine.preview. |
| `config.toml was written by a newer ham (configVersion 2); update ham (run ham update) to change it. Nothing was written`, or `ham models` or `ham runs` refusing a file with "written by a newer ham" | The file's `configVersion` is higher than your ham knows. A command wants to change the file, or a run would use keys your ham does not know. | Update ham with `ham update`. If someone else runs your stage, update ham the way you installed it (see "Client only"). Or run `ham config check`, which still runs, and remove the keys your ham does not know. |
| `config.toml changed on disk; reloaded; nothing written` | Another program or another ham changed the file after ham read it and before ham replaced it. | Run the command again. Nothing was lost. When two writers meet, the last write wins. |
| ``line 5, column 1: unknown key `goall` in [run]; did you mean `goal`?`` or `line 6, column 2: unknown table [serch]; did you mean [research]?` from `ham config check`, `ham doctor`, `ham models` or a start | ham does not know a key or table in the file, often because of a typo. A top-level key typed below a `[table]` line belongs to that table. | Correct the line the message names, or run `ham config unset <key>` or `ham config edit`. `ham config get`, `show`, `check`, `edit`, `docs` and `ham doctor` still run on a file with a bad key. |
| `WARN catalog ... catalog smoke records are N hours old (refresh them)` in `ham doctor --catalog-max-age <hours>` | You gave a limit, and the newest model smoke record is older than it. The models can still be selected, so doctor prints a warning and exits 0. Without the option, doctor states the age and prints no warning. | The warning does not block the run or mean setup is broken. Leave the option out, or tell the operator to refresh the records. |
| `FAIL catalog ... no selectable model` or `FAIL catalog ... no row has a smokedAt time` in `ham doctor` | The stage's model list is empty, or no model in it has a smoke record date. | Tell the operator. Runs cannot choose a model until the list is fixed. |
| `FAIL allowlist` or `FAIL api` in `ham doctor` | The endpoint is wrong or the stage is down. `FAIL api ... not reached` means no answer came back. | Check the endpoint with the operator. It must end with the stage name, /direct. |
| `<alias>: profile not usable: ...` from `ham runs` or the Runs screen, and `FAIL identity <alias>: profile <profile>: ...` with `not checked:` and the same cause on the other lines of that backend in `ham doctor` | The backend's `awsProfile` names a profile that your AWS config files do not define or that holds no credentials, or no Region is set for it. Signing in does not fix it. | Check `awsProfile` and `region` of that backend in `config.toml` (`ham config show`), and the profile in your AWS config files. Then run `ham doctor` again. |
| `<alias>: sign in needed: ...` from `ham runs`, or `FAIL identity <alias>: profile <profile>: ...` that says the credentials expired | The login behind that backend's profile has lapsed. | Run the command the line names, for example `aws sso login --profile <profile>`. |
| `FAIL api <alias>: not reachable: <endpoint>: ...` and `not checked: not reachable: ...` on the other lines of that backend in `ham doctor`, or `<alias>: not reachable: ...` from `ham runs` | Nothing answers at that backend's `apiEndpoint`: the address is wrong, the stage is down or removed, or a network blocks it. The profile is not checked, because no call reached the stage. | Check `apiEndpoint` of that backend in `config.toml` against `./setup.sh --status` of its account. The other backends work meanwhile. |
| `usage: no command "pul"; closest: pull; to start a run with "pul" as the prompt, add --repo, --new-repo or --s3-only and --direct` | Your first word is not a `ham` command. It is one edit from one. `ham` reads any other first word as a new run's prompt. This word has no target flag. `ham` exits 2. It starts nothing. | Fix the spelling. To use that word as the prompt, add `--repo`, `--new-repo` or `--s3-only` and `--direct`. You can also use `--prompt`. |

### Starting a run

| Symptom | Cause | Fix |
| --- | --- | --- |
| `unknown model "<x>" (from --model); choose one of: ...` | The model name is not one of the models `ham models` lists. | Run `ham models`; use opus, sonnet, sol-6.1, astra-6, glm, fable, sol, astra, or a full id. If the source says HAMH_MODEL or config default_model, follow that message's fix. |
| `model "<x>" (from <source>) is listed as <id> but has no passing smoke record, so it is not selectable yet` | The model has no passing smoke record. | Pick another model. |
| ``no rules found in <dir>: run `ham rules init` to write the default rules, or start with --no-rules`` | The rules folder is missing or empty. | Run `ham rules init`, or add `--no-rules` for this run. |
| `rule "<name>" ...`, such as `rule "AGENTS.md" cannot be called AGENTS.md: Cline would load it as a repository instruction file; rename it` | A rule file breaks a name, empty-file, or frontmatter limit. | Change the named file. Run `ham rules show` to list what would be sent. |
| `ham: POST /v1/direct/runs: HTTP 422: ... (unknown-model)` | Your `ham` build and the stage have different model lists. | Run `ham models --server` to see the stage's list. Update ham (run `ham update`), or ask the person who runs the stage. |
| `ham: the stage may have made this run; resend the same start with HAMH_IDEMPOTENCY_NONCE=<value> set: ...` after `ham: POST /v1/direct/runs: HTTP 503: ...` or a network error | Every try of the start ended with no clear answer, so the stage may have made the run or not. | Send the same start again with `HAMH_IDEMPOTENCY_NONCE=<value>`, the value the line names: the stage returns the run it made, or makes it now, and starts no second one. `ham runs` lists your runs. See [Resending a start that got no answer](#resending-a-start-that-got-no-answer). |
| `HTTP 422: <model> (<id>) cannot run on this stage: its tokens-per-minute quota <code> is 0 in account <account> (<Region>) ... (model-quota-zero)` | The stage read the model's tokens-per-minute quota in its own AWS account and it is 0, so every call of the model would be throttled. The stage started no run; a retry or a resume on that model is refused the same way. | Pick another model (`ham models --server` names each model that cannot run), or ask the account owner to raise the quota in Service Quotas (service Amazon Bedrock, the quota code in the message). The same start after the increase creates the run. With several backends, the next line names the backends that can take the run (see [Several backends](#several-backends)). |
| `This stage runs backend v<N.NN>, which does not list <model>. Update the stage (run ham update), or pick a model it lists (ham models --server shows the stage's list).` | Your `ham` is newer than the stage and offers a model the stage does not list yet. `ham` adds this sentence to the stage's refusal of the start, on the command line and on the New run screen. It says `an older backend` when the stage sent no version. | Update the stage with `ham update`, or pick a model the stage lists; `ham models --server` shows them. If someone else runs the stage, ask that person to update it. `ham` starts no other model in its place. |
| `HTTP 413: the request is <size>; a request carries at most <limit> in all ... (payload-too-large)` | The prompt, rules, skills, the attachments that stay in the request and prompt files together are over what one request carries. The message names the largest part. | Shorten the largest part, or send fewer files. An attached file that does not fit in the request is uploaded instead; the other parts must fit. A large read-only input can also go in an allowed CodeCommit repository and reach the run with `--read`. |
| `HTTP 404: this stage does not serve direct runs; ... (direct-runs-not-served)` | The endpoint belongs to a stage other than `direct`, the direct-run stage. | Use the `direct` endpoint. It ends in /direct. |
| `HTTP 400: prompt is empty (bad-request)` | The prompt is empty. | Write a prompt. |
| `usage: the prompt is given twice: --prompt-file and --prompt -; give it one way: ...` | The line gives its prompt two ways: a prompt word, `--prompt <text>`, `--text` of `ham continue`, `--prompt-file <path>` or `--prompt -`, or one of the last two twice. The sentence names both. `ham` exits 2 and reads and sends nothing. | Keep one of them. |
| `usage: a prompt of a lone - is not sent as text: --prompt - reads the prompt from standard input and --prompt-file <path> reads it from a file` | A new run or a `--check` start gives the prompt `-` as a word, or the New run screen or the message box holds a prompt of a lone `-`. `--prompt -` reads standard input, so `-` is no prompt text of a start. `ham` exits 2 and reads and sends nothing. | Pipe the prompt in with `--prompt -`, name its file with `--prompt-file <path>`, or write a longer prompt. `ham continue <runId> --text -` still sends the text `-`. |
| `usage: --prompt-file <path> is empty or blank: ...`, `usage: standard input (--prompt -) is empty or blank: ...` or `... is not UTF-8 text ...` | The file or standard input holds no prompt, or text that is not UTF-8. `ham` exits 2 before it reads the configuration, and a follow-up opens no editor for it. | Write the prompt into the file, pipe it in, or save the file as UTF-8. |
| `usage: --prompt-file <path> is <size> bytes; the limit of a request is 6,225,920 bytes ...`, `usage: standard input (--prompt -) holds more than 6,225,920 bytes ...` or `usage: the prompt from <source> is <size> bytes as the request counts it ...` | The prompt alone is longer than a request carries. A file is refused by its size before it is read; standard input is read to one byte past the limit. `ham` exits 2 and sends nothing. | Keep the prompt short and send the long text as a file with `--attach <file>`, which `ham` uploads when it does not fit. |
| `usage: the request is <size> bytes; the limit is 6,225,920 bytes ... The largest part is <part> ...` | The request that a new run, a `--check` start or `ham continue` built (the prompt beside the rules, the skills and the continue file) is over the limit, whatever the prompt's source. The files of `--attach` were placed first. `ham` exits 2 and sends nothing. | Shorten the largest part, or send less with the run. |
| `--prompt-file and --prompt - run from a shell: ...` in the message box | A `ham` start, check or `ham continue` line typed in the message box reads its prompt from a file or standard input; the box has neither. | Run the line in a shell. |
| ``HTTP 400: StartDirectRunRequest: a member has the wrong type or a value this API does not accept (line 1, column 61) (bad-request)`` | The request body does not parse. This happens when you call the API by hand or when your ham and the stage are different versions. The message names the request type, the kind of problem and the place in the body (line, then the column counted in bytes). It never repeats what you sent, so a value or a name you pasted in by mistake does not come back in the answer. The other kinds are: the body is not valid JSON, the body ends before the JSON is complete, a number out of range, a required member is missing, a member this API does not know, a member twice, and any other mismatch. | Look at the body near the line and column the message names. Run `ham --version` and update ham (run `ham update`) if the stage is newer. |
| `engines/cline.toml line <n>: ... Nothing was sent.` | The engine file holds something the check refuses: a key outside the allow-list, a locked key such as `aws.profile`, a value out of range, or settings without a `schema = 1` line. ham stopped before it sent anything. On the command line it exits with code 2. | Correct the line the message names. `ham engine cline check` lists the problems it finds. `ham engine cline unset <key>` removes a key. |
| ``this stage predates the switch of the delivery note, so it cannot start a run with run.delivery_note = false; run `ham config unset run.delivery_note` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request. ham does not send the run again without the switch, because such a stage cannot leave the block out. | Run `ham config unset run.delivery_note`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the switch of reading a stopped session's storage back, so it cannot start a run with run.recover_after_stop = false; run `ham config unset run.recover_after_stop` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request. ham does not send the run again without the switch. | Run `ham config unset run.recover_after_stop`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the switch for the earlier run's records, so it leaves them in place anyway; run `ham config unset run.remove_earlier_records` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request. Such a stage takes no records out of a first request's work tree, nor out of a follow-up's, so the run would behave as the key asks. ham does not send the run again without the switch. | Run `ham config unset run.remove_earlier_records`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the switch of the goal text, so it gives every run the fixed goal text anyway; run `ham config unset run.prompt_as_goal` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request. Such a stage gives every run the fixed goal sentence, so the run would behave as the key asks. ham does not send the run again without the switch. | Run `ham config unset run.prompt_as_goal`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the memory guard's settings, so it cannot start a run with <keys> set; run `ham config unset` for each of them or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the settings of the memory guard existed, and it refused the request. Such a stage runs no memory guard. ham does not send the run again without the settings. | Run `ham config unset` for each key the message names, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the copy interval of a run, so it cannot start a run with run.copy_every_seconds = <n>; run `ham config unset run.copy_every_seconds` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the copy interval of a run existed, and it refused the request. ham does not send the run again without the interval. The sentence names the key your config sets: for `run.copy_every_minutes` it reads `run.copy_every_minutes = <m>` and `ham config unset run.copy_every_minutes`. | Run `ham config unset` for the key your config sets, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the retries after the engine's idle timeout, so it cannot start a run with run.idle_timeout_retries = <n>; run `ham config unset run.idle_timeout_retries` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the retries after the engine's idle timeout existed, and it refused the request with the code `stage-predates-idle-timeout-retries`. Such a stage keeps its own count of resumes on the chosen route. ham does not send the run again without the setting, so that the run does not look as if it had taken it. | Run `ham config unset run.idle_timeout_retries`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the switch of the move to the same vendor's next model after a content filter, so it cannot start a run with run.content_filter_switch = false; run `ham config unset run.content_filter_switch` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request with the code `stage-predates-content-filter-switch`. Such a stage ends a run on the model provider when its content filter blocks a response. ham does not send the run again without the setting, so that the run does not look as if it had taken it. | Run `ham config unset run.content_filter_switch`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the switch of the one more try at high after a content filter, so it cannot start a run with run.content_filter_lower_effort = false; run `ham config unset run.content_filter_lower_effort` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request with the code `stage-predates-content-filter-lower-effort`. ham does not send the run again without the setting, so that the run does not look as if it had taken it. | Run `ham config unset run.content_filter_lower_effort`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the step to the next vendor's model after a content filter, so it cannot start a run with run.content_filter_other_vendor = false; run `ham config unset run.content_filter_other_vendor` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the setting existed, and it refused the request with the code `stage-predates-content-filter-other-vendor`. ham does not send the run again without the setting, so that the run does not look as if it had taken it. | Run `ham config unset run.content_filter_other_vendor`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates the switch of where the pull request of a run started from another branch points, so it cannot start a run with run.pr_into_base = false; run `ham config unset run.pr_into_base` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage was deployed before the switch existed, and it refused the request with the code `stage-predates-pr-into-base`. Such a stage opens every pull request that is no follow-up into main. ham does not send the run again without the setting, so that the run does not look as if it had taken it. | Run `ham config unset run.pr_into_base`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates copy intervals under one minute, so it cannot start a run with run.copy_every_seconds = <n>; set it to 60 or more, run `ham config unset run.copy_every_seconds` or update the stage (run ham update; ask the person who runs the stage if that is not you)`` | The stage runs a release whose shortest copy interval is one minute, and it refused the request. ham does not send the run again with another interval. | Set `run.copy_every_seconds` to 60 or more, or unset it, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| ``this stage predates engine settings; run `ham engine cline unset <key>` or update the stage (run ham update; ask the person who runs the stage if that is not you) (keys set: <list>)`` | The stage was deployed before engine settings existed, and it refused the request. ham does not send the run again without the settings. | Remove the keys with `ham engine cline unset <key>`, or update the stage with `ham update`. If someone else runs the stage, ask that person to update it. |
| `HTTP 400: ... (invalid-engine-config)` | The stage's copy of the check refused the settings. That can happen when your ham and the stage are different versions. Nothing was written. | Run `ham engine cline check`. Update ham (run `ham update`), or ask the person who runs the stage. |
| `HTTP 400: context.window_tokens exceeds the N-token context window for <model>. (context-window-exceeds-model)` | The configured window is larger than the selected model's proven limit. The request was refused before the run started. | Set `context.window_tokens` to a smaller number or `max`, or run `ham engine cline unset context.window_tokens`. Then start the run again. |
| A run ends with the label `Cline did not start` and a detail that names engine settings, or that reads `request.json is not a StartDirectRunRequest` | agentd refused the settings or could not read back what it placed for Cline, or the worker image is older than your ham and refuses them. The run stopped before the first model call. | Tell the operator. Remove the keys with `ham engine cline unset <key>` and start the run again without those settings. |
| You set a key, but the run shows no engine settings card | You may be running an older ham, which does not read the `engines/` folder. The file may set no key (an empty file, or only `schema = 1`). The run may not have placed the settings yet. | Run `ham engine cline show`. It prints the settings a run would send, or says that none is set. Update ham (run `ham update`) if it does not know the command. |
| `--no-rules and --rules say opposite things; give one`, and similar usage errors, or `... is an option of a direct run; add --direct` | The flags do not go together. These errors exit with code 2. | Remove one of the conflicting flags. |
| The name of a run stays dim (grey) in the Runs list, or under the header of the run screen | The name is a seed name, a short label cut from your prompt. The model's name may not have arrived yet. The prompt may have had fewer than 4 words. The model call, or its reply, may have failed a check. The run may be older than names. An operator may have switched the model off for the stage. A stage older than this feature sends no names, and the list then shows the first line of the prompt. | Wait a few seconds and press `r` on the Runs screen. A short prompt or an older run needs nothing. If every new run stays dim, tell the operator. |
| A run shows no tags | Tags arrive a few seconds after the run starts. They may not have arrived yet. The prompt had fewer than 4 words. Such a run makes no model call. It shows only its derived project. The model call or its reply failed a check. The run is older than tags. An operator switched the model or tags off for the stage. A run with no repository (`s3-only`) has no derived project. | Wait a few seconds and press `r` on the Runs screen. A short prompt or an older run needs nothing. Add a tag with `/tag`. If every new run stays without tags, tell the operator. |
| `this stage cannot edit tags yet: it needs a newer backend (run ham update; ask the person who runs the stage if that is not you)` after `/tag` or after `d` (remove a tag) in the tag explorer. | The stage runs a service older than the tags feature. It has no edit route. | Update the stage with `ham update`. If someone else runs the stage, ask that person to update it. Tags that were already sent still show. |
| `remove needs every run loaded: press r to load them all, then d` in the tag explorer. | The explorer holds only the newest 100 runs. Removing a tag everywhere would miss the others. | Press `r` to read every page of the list, then `d`. |
| `remove needs every run loaded: they are still loading` in the tag explorer. | The Runs list has shown its newest runs and is still loading the older ones. | Wait until the title says that all runs are loaded, then press `d`. |

### A run that stops or does not deliver

| Symptom | Cause | Fix |
| --- | --- | --- |
| The start line is `blocked: refused: cc:<name> is not on the allowlist of this stage; an operator allows it with ham-admin repos allow cc:<name>` (or one of the two `outside the ...` sentences of the row below), or `blocked: refused for --read: <reason> \| <reason> \| ...` with one reason for each repository given with `--read` that the stage does not admit (after the target's own reason when it is refused too), exit 12, and no run id | The stage refused the start: the repository, or a repository the run would read, is outside its allowlist or its repository names. No run was made. | The operator allows the repository with `ham-admin repos allow cc:<name>` (or changes the repository names with `./setup.sh --update --repo-name`); the command takes a name that `--new-repo` makes under every rule. Then run the same command again. Add `--check` to the same line first to see every reason the stage would give, with nothing started; it exits 0 once the start would be admitted. |
| The run ends `blocked`, `blocked: <reason>` with `refused: cc:<name> is not on the allowlist of this stage; an operator allows it with ham-admin repos allow cc:<name>`, `refused: cc:<name> is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name '<name>,hamh-e2e-*'` or `refused: cc:<name> is outside the repository names this stage allows (<rule>); the stage owner can allow it with ./setup.sh --update --repo-name '<name>,<rule>'` | The repository is outside the stage's allowlist or its name is outside the stage's repository names. The exact wrapper around the reason may differ. | The operator allows the repository with `ham-admin repos allow cc:<name>`; the section [Allow a repository for pull requests](../README.md#allow-a-repository-for-pull-requests) of `README.md` shows how to get `ham-admin`. Then start a new run. |
| The run ends `blocked`, `blocked: <reason>` with `refused for --read: cc:<name> ...` (the texts of the row above, for a repository given with `--read`; one reason names every such repository, separated by ` \| `), `--read cc:<name>@<branch>: <branch> does not exist in cc:<name>` or `refused: --read cc:<name> has no default branch (an empty repository); name a branch with @<branch>` | A repository the run reads is outside the stage's allowlist or its repository names, does not have the branch after `@`, or is empty and no branch was named. The engine did not start. | For `refused for --read:`, the operator allows the repository as for a target (the row above). Otherwise name a branch the repository has after `@`, or leave that repository out. Then start a new run. |
| The run ends `blocked` with `EC2 had no free capacity for the machine this --compute instances run asked for.` | The run asked for the Instances machine and EC2 had no machine of that type free in the stage's zone when the session started. The service's own words follow the two sentences. | Start the run again later, or start it without `--compute instances` to run in the standard session. With several backends, `ham watch` names the other backends on standard error (see [Several backends](#several-backends)). |
| The run ends `blocked`, exits 12, and has no zip | Delivery found a secret, an engine configuration change, a file over 2 GB, a bundle over 2 GiB, or a path outside allowed paths. A run that targets a repository is also blocked for a change under `.github/workflows/` or to a root `buildspec.yml`. Another cause is that nothing was saved. | Read the reason after `blocked:`. It ends with the way to get the work back when there is one. A repository run blocked only for a workflow file or a root `buildspec.yml`: `ham continue <runId> --s3-only '<prompt>'` delivers all of its work in a zip. If the run saved a snapshot, `ham pull <runId> --snapshot` downloads the latest one: the work as Cline left it when the service saved the end state, else the last copy made while Cline worked. A run whose session never started, failed while it was set up, or died before its first copy has none, and a run that changed no file has no work to download. Otherwise remove the repository problem or change the prompt, then start a new run. |
| Label `Cline did not start` | Setup found a missing, changed, or shadowed rule before sending the prompt. A shadowed rule shares a repository rule's name; another cause is Cline reporting a different model. | Run `ham rules show`. Remove the same-named repository rule from .clinerules or rename yours, then restart. |
| Label `Cline stopped: no output for the silence limit` | Cline wrote nothing for 900 seconds. | Pull the delivered work so far with `ham pull <runId>`. Read what is there, then start another run with a more focused prompt that names what is left. |
| Label `Cline stopped: Cline ended the run itself` | Cline's loop guard reached 5 identical tool calls in a row, or its mistake limit reached 6 failed tool calls in a row. | Answer the question: `s` starts a fresh chat, and `p` sends something different. You can also read Cline's last message in EVIDENCE.md, narrow the prompt and start again. |
| Label `Cline stopped: the harness ended the run (…)` with “the session disk is full” in the brackets | Error -32603 came while the checkout held 960 MiB or more, or the root volume had less than 512 MiB free. | Read the numbers in the brackets. Pull the delivered work with `ham pull <runId>`. Start another run with a smaller build, or send `ham say` asking Cline to delete build output first. When the brackets show no free space on the root volume, or a test write failed while the root volume was below its low mark (the brackets then show, for example, `root 300 MiB free`), the run asked nothing and ended at once: go on with `ham continue <runId>`, as the notice says. See “When the session disk is full”. |
| A notice “The session's storage refused a write while its files add up to … MiB of 1024 MiB”, or a label with “the engine reported no space left on device” “the session's storage refused a write” or “the session's storage refused the write of .git/config for 270 s” in the brackets | The session's storage refused a write while its files did not fill it. On this storage that has meant that data the session wrote was still waiting to be backed up; in measurements each refusal ended by itself, the longest after about a minute and a half, and with a large repository it came again. | Look for empty files in the work: a file that a command wrote in that time can be empty. The notice prints the command that downloads the last copy saved before ham first saw it; `ham pull <runId> --snapshot` downloads the newest copy, and `ham emptied <older copy> <newer copy>` lists the files that are empty in the newer one and were not in the older one. See “When the session's storage refuses writes”. |
| Label `Cline stopped: the model provider failed` | Bedrock returned throttling or a service error, or refused every route, after Cline's retries, the harness's resumes and its switches to other routes. | Pull the delivered work with `ham pull <runId>`. Wait and start again, or pick another model with `--model`. |
| `ham: run <runId> is not waiting for you. Its last question was ...` | The question is closed: answered, expired, finished or cancelled. Or Cline has not asked one. | Read the end of `ham watch <runId>`. Start a new run if this run ended. |
| `queued, not acknowledged yet: the run may have ended; run: ham watch <runId>` | The service queued your answer, but agentd did not acknowledge it within 20 seconds. The run may have ended, or the window closed. | Run `ham watch <runId>`. If the question is still open, send the answer again with the same command. |
| `this question was already answered with <action>` | Another terminal answered first. | Nothing to do. Read the run with `ham watch`. |
| `the answer window closed` (HTTP 410) | The wait ended before your answer. | The run finished with what exists. Pull the zip. Start a new run, and raise `input_wait_minutes` next time. |
| The dashboard shows the text of a question with no card and no keys | Your `ham` is an older build that does not draw the question card. `ham doctor` warns `backend newer than this ham` when the stage is newer than your build. | Update ham (run `ham update`). Then answer with the keys or with `ham finish`. |
| Nobody was there and the run finished | The window ended. The detail says "Nobody answered in N min, so the run finished with what exists." | Read the zip's `EVIDENCE.md`. Set a longer wait for the next run. |
| Label `Cline stopped: it ended its turn without changing a file` | Cline wrote a final message but left every file as it was, for example on a task it judged impossible. The zip holds the unchanged repository, and no pull request opens. | Read Cline's last message in EVIDENCE.md. Rewrite the prompt so that it can be done, then start again. |
| The Detail line begins `Ran on <model> after <n> switches.` | The model you chose kept failing, so the harness moved the run to other routes. The work can come from more than one model. | Read "When the model provider fails". Pull the zip and check the work. Start again with `--model` if you need one model. |
| A run takes much longer than usual | Bedrock is failing. The harness is resuming, switching routes or waiting between probes. The wait grows to 5 minutes between probes. | Wait, or run `ham cancel <runId>` to stop it and keep the work. At the time limit the label is `Cline stopped: the run reached its time limit`. |
| Label `Cline stopped: the run reached its time limit` | The run used its time, up to 7 h 45 min. | Pull the zip with `ham pull <runId>`. Start a new run with a prompt that names what is left. |
| Label `Cline stopped: the session was lost` | The run's last session stopped answering for more than 600 seconds and no new session started: 3 sessions in a row were lost, the run had no time left, or the session's storage was read back nearly full (the run's notice says how full; a follow-up run with `ham continue <runId> --compute instances`, where the stage has such machines, keeps the workspace folder on the machine's own disk). The service delivers its last saved snapshot, which can lack up to about 15 seconds of file changes (the interval of `run.copy_every_seconds` or `run.copy_every_minutes` when one of them is set) plus the time one copy takes, or more for a repository whose copies take long or while the run says that a copy is late or could not be saved; the detail says "The work is the last saved snapshot" with the time it was taken, then how many files of that copy differ from the engine's last commit, with the first names; `EVIDENCE.md` in the zip lists them. | Pull the zip with `ham pull <runId>` if one exists, look for missing work, and start a new run that names it. |
| Notice `No event from the run's session since <time>` | The worker of the session has missed two of its events in a row, and half a minute more has passed. A session that sends no heartbeat for 600 seconds is lost: the service starts a new session, and the run goes on. The new session starts from the files the service read back from the lost session's own storage when its checks leave no doubt, and from the last saved copy of the work otherwise. After your cancel is recorded, no new session starts. The run ends when the service calls the session lost. The service then delivers by the rule that `ham cancel` printed. | Wait: the run goes on by itself. `ham pull <runId> --snapshot` downloads the last saved copy at any time. |
| `ham watch` ends with `ended early: FAILED ...`, ABORTED, or TIMED_OUT; the run is `cleared` and exits 15 | The workflow stopped for an AWS-side reason. Another cause is a cancel that clears the run: `ham cancel <runId> --discard`, or a cancel of a run whose first session had not started. | Tell the operator to read the execution. |
| The run is `complete` with exit code 0, but the PR is missing | `--s3-only` or a head equal to the base opens no pull request. Opening may also have failed; the detail says `pull request not opened: <reason>`. | Run `ham pr <runId>` to see the reason. Get the code with `ham pull <runId>` or `ham clone <runId>`. |

### Downloading and cloning

| Symptom | Cause | Fix |
| --- | --- | --- |
| `no matching artifact; the run has none yet` | The zip is not ready, or the run has no zip. | Wait for the run to end with `ham watch <runId>`. Check `ham runs`. |
| `another download of <file> holds <lock file> and has written nothing for 5m` | Another `ham` is downloading the same file and made no progress for 5 minutes. It may be stuck. | End that `ham` process, then run the command again. A `.part` file it left is used to resume. |
| `sha256 mismatch: downloaded <a>, object metadata says <b>` | The download is damaged. | Repeat `ham pull <runId>`; it resumes from the saved `.part` file and checks again. Tell the operator if the problem persists. |
| `git is not available (...)` followed by "On macOS, install the Xcode command line tools with xcode-select --install; on Linux, install the git package" | `ham clone` needs a working git. On a Mac without command line tools, /usr/bin/git is a stub. | Run `xcode-select --install` on Mac, or install the git package on Linux. Nothing was cloned. |
| `<dir> already exists and is not empty. Give a directory that does not exist or is empty: ham clone <runId> <directory>` | The destination contains files. A symbolic link, file, or current folder is also refused. | Pick a new or empty folder. Use `ham clone <runId> <directory>`. |
| ``"<x>" is not a run id; use the id `ham runs` prints`` | The run id has a typo. | Copy the id from `ham runs`. |
| `run <runId> has no zip or partial zip yet; ham clone needs a delivery. Follow the run with ham watch <runId>.` | The run has not delivered. | Wait, or use `ham watch <runId>` to see why it stopped. |
| The download link no longer opens | Links last 15 minutes. | Run `ham link <runId>` to get a new link. |
| `could not open the link: ... (set HAMH_OPEN_COMMAND to a program that opens a URL)` in the dashboard's notice line | `o` could not run the program that opens links: `open` on macOS, `xdg-open` on Linux. | Install `xdg-open`, or set `HAMH_OPEN_COMMAND` to a program that opens a URL. Press `d` to download the zip, or run `ham link <runId>`. |
| `ham: git push failed (exit <n>). ham never forces a push: ...` | Git refused the push. The remote branch has other history, the URL is wrong, or your credentials may not write there. Git's own lines above the message say which. | Push to a new branch with `--branch <name>`, or fix the URL or your SSH key or credential helper. |
| `usage: ham push: the git URL carries a credential ...` | The URL has a password or a token in it. | Give the plain URL, such as `https://host/group/repo.git`, and let git find your credentials. |
| `HTTP 409: run <runId> is complete; it cannot change (run-finished)` from `ham cancel` | The run already finished. | Nothing remains to stop. Pull the result with `ham pull <runId>`. |

## FAQ

**Does setup deploy AWS infrastructure?**

Yes.
`setup.sh` is the single entry point for Hyperscale Agent Meta Harness.
On a terminal, its first question asks whether you want full setup (backend and client) or client-only setup, and `--full` or `--client-only` skips that question.
Full setup installs a runner, a CodeBuild project, in your AWS account.
The runner builds and deploys the backend there with CDK and CloudFormation.
It also builds the terminal app, `ham`, in your account.
Setup downloads the client from your own bucket and installs and configures it.
The only tool you must already have is the AWS CLI, version 2 (plus git, or a zip download of this repository, to get setup.sh). Installing the client and the full setup need git on PATH. The full setup and `--update` also need a git clone; a zip download does not work for them. `--status`, `--doctor` and `--teardown` need neither git nor a clone.
See [Install](#install).

**How do I stop the charges?**

Run `./setup.sh --teardown` to remove the stage, your backend deployment.
The NAT gateway, the Network Firewall endpoint and the interface endpoints bill every hour while the stage exists.
Teardown runs with your own AWS credentials and asks once before it deletes.
Download the results you want with `ham pull <runId>` first; teardown deletes the stage's results bucket and run table.
Run it as the identity that ran setup, so that it can empty the Go module store.
To skip the question, add `--yes --acknowledge-teardown --account-id <account id>`.
AgentCore network interfaces can remain for up to 8 hours after the runtime is deleted.
The network resources they hold are listed as `RETAINED`. Run `./setup.sh --teardown` again after AWS releases them.
The CDK bootstrap stack, with its bucket and container repository, stays in your account.
KMS keys and secrets that CloudFormation scheduled for deletion are listed with their dates.
`./setup.sh --teardown` puts the Bedrock invocation logging setting back to the state recorded by a deploy with `enable-and-restore`, when the setting still names the stage's log group. In every other case it leaves the setting as it is. The stage's KMS keys wait 30 days before AWS deletes them, and the `pending:` lines give the dates.

**Can I set up a second computer?**

Yes.
Clone the repository on that computer and run `./setup.sh --update` to build and download a client in your account.
When the stage already runs the commit of that clone, the update only gets the client.
A clone older than the stage's commit stops the update with exit 7, and the message names `git pull`.
When the stage records a commit that your clone does not hold, a lower recorded `VERSION` goes ahead, and any other answer stops the update with exit 7 and names a new clone or `git pull` when your clone is older than the stage, and `--revision` when it is not.
An update takes about 30 minutes when it reuses the Cline binary from the earlier build, and about 21 to 27 minutes more when the Cline binary must be rebuilt.
The receipt, setup's local record on the first computer, is a cache.
AWS holds the state.
If you have `ham` installed, run `./setup.sh --client-only --endpoint <stage-URL>` to configure it for your stage. If you need `ham`, run `./setup.sh --client-only --build --endpoint <stage-URL>` or replace `--build` with `--from <directory>` for a directory that holds `ham` and `SHA256SUMS`.

**What if setup stops halfway?**

Run `./setup.sh` again.
It attaches to the build it started and never starts a second one.
Exit code 6 means the operation is running and is safe to resume.
Exit code 7 means a conflicting operation or a source or configuration mismatch.
Setup tells you what to change.

**Does a run stop when my sign-in expires?**

No; the run works in the stage's AWS account, and each session gets short-lived credentials from the service, which renews them while the session works.
Your own sign-in signs only the calls of `ham`: start, watch, answer and download.
When it has ended, `ham` says what to run (for an SSO profile, `aws sso login --profile <name>`); then `ham watch <runId>` picks the run up again.
A question the run asks waits for your answer as long as `--input-wait` says (30 minutes for a run started in the terminal app); without an answer the run finishes with what exists.

**Does the run keep going if I close my laptop?**

Yes; the session runs in AWS, and `ham` only watches.
Come back with `ham watch <runId>` or `ham runs`.

**Can I follow a run from another computer?**

Yes; install `ham` there and set the same endpoint.
Use an identity from the same account.
Then use `ham watch <runId>`, `ham pull <runId>`, or `ham clone <runId>`.

**What does "Cline reported done" mean?**

Cline ended its turn and wrote a final message.
At least one file must also have changed.
With 0 changed files, you see "Cline stopped: it ended its turn without changing a file".
Cline giving up after changing at least one file still reads "Cline reported done".
The product makes no judgment. Without a test report it also ran no test; with one it ran the repository's own test commands in a clean copy of the delivered head and shows what they did.
Read the zip's EVIDENCE.md and run the tests yourself.

**Why does the card show no gates and tests?**

A direct run has no gates or verdicts.
The card therefore has no Evidence block. Its Outcome line says how Cline stopped.

**Why does exit code 0 not mean success?**

The run is complete when a zip exists.
Cline may have stopped halfway.
Read the label.

**Can I use GitHub or GitLab?**

GitHub and GitLab delivery are not supported.
Use CodeCommit with `--repo cc:hamh-e2e-<name>` (or another name the stage allows), or use `--s3-only`.
You can also use `ham pull <runId>` and `ham clone <runId>`.

**Can I use my own rules and my repository's AGENTS.md together?**

Yes; your rules enter Cline's session rules folder, while repository files load as usual.
Your default rules tell Cline to follow your file on conflicts and name the repository rule set aside.
A repository rule sharing your rule's name stops the run before startup.

**Can I change Cline's behaviour, for example turn on nudges?**

Edit continue.md and set max_nudges above 0.
The product changes nothing else about Cline.

**Which model should I use?**

Claude Sonnet 5.5 is the default.
The others you can pick without a setting are Claude Opus 5.5, GPT-6.2 Sol, GPT-6.2 Astra, GPT-6.1 Sol, GPT-6 Astra and GLM 5.3.

**Where does the name of a run come from?**

A small model, Claude Haiku 5.5, writes a name of 5 to 7 words from your prompt a few seconds after the run starts.
Until then, and for runs older than names, the list shows a seed name in dim text: a short label cut from the start of your prompt.
The model sees at most the first 2,000 and the last 1,000 characters of the prompt, with known credential shapes hidden.
Cline keeps the model you chose and never uses the small model.
Read [The model that names runs](#the-model-that-names-runs).

**Where do the tags of a run come from?**

Your repository run shows `project:<repository>` at once.
A few seconds after your run starts, Claude Haiku 5.5, a small model, writes up to 6 topic and tech tags from your prompt.
It sees at most the first 2,000 and last 1,000 prompt characters, with known credential shapes hidden.
It sees a list of your own recent tags to reuse your words, and never writes a project tag.
You add and remove tags with `/tag` in your run's message box or the tag explorer (`t` on the Runs screen), and removed tags stay removed.
Cline keeps the model you chose and never uses the small model.
Read [Tags](#tags) in the Runs chapter.

**What happens if the model provider fails during my run?**

The harness resumes Cline on the same model up to three times, then switches the same session to other models, and waits and probes when every route is down.
Read "When the model provider fails".

**Why did my run end on a different model?**

The `Detail` line says `Ran on <model> after <n> switches.`
This means the model you chose kept failing.
The harness moved the run to other routes.
Cline's own stop does not cause a switch.
The `Model` line still names the model you chose.

**Does the session use my AWS credentials?**

No; each session gets its own short-lived credentials from the service.
No long-lived key and no GitHub token enters the VM.

**Can the agent reach the internet?**

Access covers only Amazon Bedrock, api.osv.dev, the vulnerability database, and package installs through the stage's loopback package proxy.
Telemetry from Cline is compiled out.

**How do I see what a run cost?**

The card has a Tokens and USD line when the stage reported usage for the run.
A run with no reported usage has no such line.
