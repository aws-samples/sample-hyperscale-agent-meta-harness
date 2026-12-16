"""Tests for infra/setup-runner-policy.json, the checked-in list of what the setup runner may call, and for its agreement with the scripts and the template.

The policy file holds the statements of the runner role (and of its permissions boundary) and a table of every AWS CLI call that the scripts the
runner role's credentials reach make (`calls`). Three things are held here: the statements are narrow (no wildcard action, no IAM, every wildcard
resource listed and explained), the table matches the scripts both ways (a script that starts to call an API the table lacks fails, and so does a
table entry for a call that is gone), and every runner action in the table is allowed by the statements and by the boundary.
"""

from __future__ import annotations

import re
import unittest
import uuid

import setup_runner_support as sup

POLICY = sup.policy() if sup.POLICY_PATH.is_file() else {}
TEMPLATE = sup.template() if sup.TEMPLATE_PATH.is_file() else {}

# Issue 1380: what the stage data key encrypts at rest, one row per resource: the stack that encrypts it, the name call of infra/lib/config.ts `names` it
# names, the service a call on it reaches the key through (kms:ViaService), and its ARN in the policy file's tokens. DataKeyCase holds the list to the stacks.
DATA_KEY_ALIAS = "alias/hamh-direct-data"
DATA_KEY_AT_REST = "kmsMasterKeyId: security.dataKeyArn"
DATA_KEY_ENCRYPTS = (
    ("infra/lib/stacks/data.ts", "names.table(cfg)", "dynamodb", "arn:{partition}:dynamodb:{region}:{account}:table/hamh-direct-harness"),
    ("infra/lib/stacks/data.ts", "names.bucket(cfg)", "s3", "arn:{partition}:s3:::hamh-direct-harness-{account}"),
    ("infra/lib/stacks/research.ts", "names.researchTable(cfg)", "dynamodb", "arn:{partition}:dynamodb:{region}:{account}:table/hamh-direct-research"),
)
# The name patterns of infra/lib/config.ts that the rows above write out for the stage direct.
NAME_PATTERNS = {"table": "${cfg.prefix}-harness", "bucket": "${cfg.prefix}-harness-${ACCOUNT}", "researchTable": "${cfg.prefix}-research"}
# A property of a stack that sets the data key as the key of a resource (the property name is group 1). Resource: and environment values are not keys of a resource.
DATA_KEY_PROPERTY = re.compile(r"\b(kmsMasterKeyId|encryptionKey|kmsKeyId)\s*:\s*security\.dataKeyArn\b")
# The resources that the data key encrypts and that no runner statement reads or writes as data: the CodeArtifact domain (the runner calls CodeArtifact's
# API, not the domain's storage) and the image-build project (the runner starts and reads its builds; the build's own role uses the key). The guess that the
# runner needs no grant for them comes from the calls the runner makes, not from a live run.
DATA_KEY_OUTSIDE = (("infra/lib/stacks/image-build.ts", "encryptionKey"), ("infra/lib/stacks/packages.ts", "encryptionKey"))
# The data-plane actions on those resources, with the KMS actions each is held to: a read decrypts and an S3 write takes a data key; a DynamoDB write is
# held to the pair that the stage's own DataKeyThroughDynamoDb of infra/lib/stacks/control.ts grants.
DATA_KEY_NEEDS = {
    "s3:GetObject": ("kms:Decrypt",), "s3:GetObjectVersion": ("kms:Decrypt",), "s3:PutObject": ("kms:GenerateDataKey",),
    "dynamodb:GetItem": ("kms:Decrypt",), "dynamodb:BatchGetItem": ("kms:Decrypt",), "dynamodb:Query": ("kms:Decrypt",), "dynamodb:Scan": ("kms:Decrypt",),
    "dynamodb:PutItem": ("kms:Decrypt", "kms:GenerateDataKey"), "dynamodb:UpdateItem": ("kms:Decrypt", "kms:GenerateDataKey"),
    "dynamodb:DeleteItem": ("kms:Decrypt", "kms:GenerateDataKey"), "dynamodb:BatchWriteItem": ("kms:Decrypt", "kms:GenerateDataKey"),
}


def data_key_arn() -> str:
    """A key ARN of the data key in the policy file's tokens; the key id is made at run time."""
    return "arn:{partition}:kms:{region}:{account}:key/" + str(uuid.uuid4())


def reaches(pattern: str, resource: str) -> bool:
    """Whether a statement's resource pattern names `resource` or something under it (an object of a bucket, an index of a table)."""
    return sup.pattern_matches(pattern, resource) or pattern.startswith(resource + "/") or sup.pattern_matches(pattern, resource + "/x")


def data_key_gaps(statements, boundary) -> list:
    """One line for each data-plane action of an Allow statement (an action of `DATA_KEY_NEEDS` that one of its action patterns covers) on a resource the data
    key encrypts whose KMS action has no Allow on the data key that names the alias and holds through the service of the call, or that the boundary does not
    allow through that service."""
    gaps = []
    key = data_key_arn()
    for st in statements:
        if st.get("Effect") != "Allow":
            continue
        # Each action of the statement is expanded with the IAM wildcard rule (`sup.pattern_matches`), so `dynamodb:*` or `s3:Get*` is checked
        # as every data-plane action it covers.
        granted = sup.as_list(st.get("Action"))
        for action in (a for a in DATA_KEY_NEEDS if any(sup.pattern_matches(g, a) for g in granted)):
            for res in sup.as_list(st.get("Resource")):
                for _, _, service, arn in DATA_KEY_ENCRYPTS:
                    if not (action.split(":", 1)[0] == service and reaches(res, arn)):
                        continue
                    via = f"{service}.{{region}}.amazonaws.com"
                    context = {"kms:ViaService": via, "kms:ResourceAliases": [DATA_KEY_ALIAS]}
                    for kms in DATA_KEY_NEEDS[action]:
                        named = [s for s in statements if s.get("Effect") == "Allow" and sup.statement_covers(s, kms, key)
                                 and sup.as_list((s.get("Condition") or {}).get("ForAnyValue:StringEquals", {}).get("kms:ResourceAliases")) == [DATA_KEY_ALIAS]
                                 and via in sup.as_list((s.get("Condition") or {}).get("StringEquals", {}).get("kms:ViaService"))]
                        if not (named and sup.is_allowed_on(named + [s for s in statements if s.get("Effect") == "Deny"], kms, key, context)):
                            gaps.append(f"{st['Sid']}: {action} on {res} needs {kms} on the data key through {via}")
                        elif not sup.is_allowed_on(boundary, kms, key, context):
                            gaps.append(f"{st['Sid']}: {action} on {res} needs {kms} on the data key through {via}, which the boundary does not allow")
    return gaps


def need(test: unittest.TestCase) -> None:
    if not sup.POLICY_PATH.is_file():
        test.fail(f"{sup.POLICY_PATH.relative_to(sup.REPO)} does not exist")


class ShapeCase(unittest.TestCase):
    def setUp(self) -> None:
        need(self)

    def test_top_level_keys(self) -> None:
        self.assertEqual(sorted(POLICY), ["boundary", "calls", "note", "platform", "schema", "statements", "unscopable"])
        self.assertEqual(POLICY["schema"], "1")

    def test_statements_have_unique_sids_and_the_iam_fields(self) -> None:
        for name in ("statements", "boundary"):
            sids = [s["Sid"] for s in POLICY[name]]
            self.assertEqual(len(sids), len(set(sids)), f"{name}: a Sid twice")
            for st in POLICY[name]:
                self.assertIn(st["Effect"], ("Allow", "Deny"), st["Sid"])
                self.assertTrue(sup.as_list(st.get("Action")), f"{name}/{st['Sid']}: no Action")
                self.assertTrue(sup.as_list(st.get("Resource")), f"{name}/{st['Sid']}: no Resource")
                self.assertNotIn("NotAction", st, st["Sid"])
                self.assertNotIn("NotResource", st, st["Sid"])
                self.assertRegex(st["Sid"], r"^[A-Za-z0-9]+$")

    def test_tokens_are_the_three_pseudo_parameters_and_the_expiry(self) -> None:
        text = sup.POLICY_PATH.read_text(encoding="utf-8")
        self.assertEqual(sorted(set(re.findall(r"\{([A-Za-z]+)\}", text))), ["account", "authorityExpires", "partition", "region"])


class NarrowCase(unittest.TestCase):
    def setUp(self) -> None:
        need(self)

    def test_no_allow_statement_has_a_wildcard_action(self) -> None:
        for st in (s for s in POLICY["statements"] if s["Effect"] == "Allow"):
            for action in sup.as_list(st["Action"]):
                self.assertNotEqual(action, "*", st["Sid"])
                self.assertFalse(action.endswith(":*"), f"{st['Sid']}: {action}")

    def test_iam_organizations_and_account_are_denied_and_never_allowed(self) -> None:
        for st in (s for s in POLICY["statements"] if s["Effect"] == "Allow"):
            for action in sup.as_list(st["Action"]):
                self.assertFalse(re.match(r"(iam|organizations|account):", action), f"{st['Sid']} allows {action}")
        denied = [s for s in POLICY["statements"] if s["Effect"] == "Deny"]
        for service in ("iam", "organizations", "account"):
            self.assertTrue(any(f"{service}:*" in sup.as_list(s["Action"]) for s in denied), f"{service}:* is not denied")

    def test_a_wildcard_resource_is_listed_and_explained(self) -> None:
        listed = POLICY["unscopable"]
        used = set()
        for st in POLICY["statements"]:
            if st["Effect"] == "Allow" and "*" in sup.as_list(st["Resource"]):
                self.assertEqual(sup.as_list(st["Resource"]), ["*"], st["Sid"])
                used.update(sup.as_list(st["Action"]))
        self.assertEqual(sorted(used), sorted(listed), "the actions allowed on every resource and the unscopable list differ")
        for action, reason in listed.items():
            self.assertGreaterEqual(len(reason), 40, f"{action}: say why it cannot name a resource")

    def test_a_wildcard_resource_statement_is_held_by_a_condition(self) -> None:
        for st in POLICY["statements"]:
            if st["Effect"] == "Allow" and sup.as_list(st["Resource"]) == ["*"]:
                self.assertIn("Condition", st, f"{st['Sid']} allows every resource with no condition")

    def test_s3_writes_name_a_prefix_of_a_bucket(self) -> None:
        for st in POLICY["statements"]:
            if st["Effect"] == "Allow" and any(a in ("s3:PutObject", "s3:DeleteObject") for a in sup.as_list(st["Action"])):
                for res in sup.as_list(st["Resource"]):
                    self.assertRegex(res, r"^arn:\{partition\}:s3:::[a-z0-9{}-]+/[a-z][a-z0-9/-]*/\*$", f"{st['Sid']}: {res}")

    def test_the_runner_writes_the_setup_bucket_under_exactly_three_prefixes(self) -> None:
        """results/ (result.json, phases.jsonl, records), client/ (the built client) and bootstrap/ (the CDK bootstrap template of a bootstrap-template build). Never source/,
        config/ or lease/: the runner reads what setup.sh uploads and does not change it."""
        prefixes = sorted(res.rsplit("/", 2)[-2] for st in POLICY["statements"] if st["Effect"] == "Allow" and "s3:PutObject" in sup.as_list(st["Action"])
                          for res in sup.as_list(st["Resource"]) if "hamh-setup-" in res)
        self.assertEqual(prefixes, ["bootstrap", "client", "results"])

    def test_s3_never_allows_delete(self) -> None:
        for st in POLICY["statements"]:
            for action in sup.as_list(st["Action"]):
                if st["Effect"] == "Allow":
                    self.assertFalse(action.startswith("s3:Delete"), f"{st['Sid']}: {action}")

    def test_assume_role_names_exact_roles_of_the_account(self) -> None:
        for st in POLICY["statements"]:
            if "sts:AssumeRole" in sup.as_list(st["Action"]):
                for res in sup.as_list(st["Resource"]):
                    self.assertRegex(res, r"^arn:\{partition\}:iam::\{account\}:role/(cdk-hnb659fds-[a-z-]+-role-\{account\}-\{region\}|hamh-direct-gomod-filler)$")

    def test_the_statements_that_assume_a_role_end_at_the_expiry(self) -> None:
        """AuthorityExpires: a runner that is left behind cannot assume the CDK roles (and with them act as an administrator) after the time setup.sh wrote at its
        last install. Only these two statements assume a role, and both carry the condition."""
        assume = sorted(s["Sid"] for s in POLICY["statements"] if "sts:AssumeRole" in sup.as_list(s["Action"]))
        self.assertEqual(assume, ["AssumeCdkBootstrapRoles", "AssumeGomodFiller"])
        for st in (s for s in POLICY["statements"] if s["Sid"] in assume):
            self.assertEqual(st["Condition"], {"DateLessThan": {"aws:CurrentTime": "{authorityExpires}"}}, st["Sid"])

    def test_d1329cfix_the_control_api_configuration_grant_ends_at_the_expiry(self) -> None:
        """Review of issue 1329, part c: the runner may read and update the configuration of the stage's control-api function (the deploy writes its
        variable HAMH_STAGE_DEPLOYED), and that grant ends at AuthorityExpires as the statements that assume a role do, so a runner that is left behind
        (a failed setup, --keep-runner) cannot change the live API function's environment after that time. The boundary still allows the actions."""
        lam = sorted(s["Sid"] for s in POLICY["statements"] if s.get("Effect") == "Allow"
                     and any(a.startswith("lambda:") for a in sup.as_list(s["Action"])))
        self.assertEqual(lam, ["ControlApiEnvironment"])
        st = next(s for s in POLICY["statements"] if s["Sid"] == "ControlApiEnvironment")
        self.assertEqual(st.get("Condition"), {"DateLessThan": {"aws:CurrentTime": "{authorityExpires}"}}, "the policy file")
        in_template = sup.canonical_statements(TEMPLATE["Resources"]["RunnerRole"]["Properties"]["Policies"][0]["PolicyDocument"]["Statement"])
        self.assertEqual(in_template["ControlApiEnvironment"].get("Condition"), {"DateLessThan": {"aws:CurrentTime": "{authorityExpires}"}}, "the template")
        for action in ("lambda:GetFunctionConfiguration", "lambda:UpdateFunctionConfiguration"):
            self.assertTrue(sup.is_allowed_on(POLICY["boundary"], action, st["Resource"], {}), action)

    def test_every_resource_names_this_project_or_the_cdk_bootstrap(self) -> None:
        for st in POLICY["statements"]:
            aliases = (st.get("Condition") or {}).get("ForAnyValue:StringEquals", {}).get("kms:ResourceAliases")
            for res in sup.as_list(st["Resource"]):
                if res == "*":
                    continue
                if aliases:
                    # A KMS key ARN holds no name; the alias condition names the stage's data key.
                    self.assertEqual(sup.as_list(aliases), ["alias/hamh-direct-data"], st["Sid"])
                    continue
                self.assertRegex(res, r"hamh-setup-|hamh-direct|hamh_direct_|/hamh/|cdk-hnb659fds|cdk-bootstrap/hnb659fds", f"{st['Sid']}: {res}")


class TableCase(unittest.TestCase):
    def setUp(self) -> None:
        need(self)

    def test_entries_have_the_fields_and_a_script_that_exists(self) -> None:
        for c in POLICY["calls"]:
            self.assertIn(c["script"], sup.RUNNER_SCRIPTS)
            self.assertIn(c["service"], sup.KNOWN_SERVICES)
            self.assertRegex(c["operation"], r"^[a-z][a-z0-9-]*$")
            self.assertIsInstance(c["actions"], list)
            ways = [k for k in ("local", "open", "role", "guarded") if k in c]
            self.assertLessEqual(len(ways), 1, f"{c['script']} {c['service']} {c['operation']}: {ways}")
            if ways:
                self.assertGreaterEqual(len(c[ways[0]]) if isinstance(c[ways[0]], str) else 1, 1)

    def test_no_entry_twice(self) -> None:
        keys = [(c["script"], c["service"], c["operation"]) for c in POLICY["calls"]]
        self.assertEqual(len(keys), len(set(keys)))

    def test_every_call_of_every_script_is_in_the_table(self) -> None:
        for rel in sup.RUNNER_SCRIPTS:
            if not (sup.REPO / rel).is_file():
                continue
            missing = sorted(sup.scan_calls(rel) - sup.table_pairs(POLICY, rel))
            self.assertEqual(missing, [], f"{rel} calls the AWS API {missing}: add it to the calls of infra/setup-runner-policy.json with the IAM actions it needs, and to the statements")

    def test_the_table_lists_no_call_that_is_gone(self) -> None:
        for rel in sup.RUNNER_SCRIPTS:
            if not (sup.REPO / rel).is_file():
                continue
            stale = sorted(sup.table_pairs(POLICY, rel) - sup.scan_calls(rel))
            self.assertEqual(stale, [], f"{rel} no longer makes the call(s) {stale}: remove them from infra/setup-runner-policy.json")

    def test_a_script_that_gains_a_call_fails_the_check(self) -> None:
        rel = "scripts/lib/deploy.py"
        text = sup.read(rel) + '\n        self.aws("lambda", "invoke", "--function-name", "x")\n'
        added = sup.scan_calls(rel, text) - sup.table_pairs(POLICY, rel)
        self.assertEqual(added, {("lambda", "invoke")})
        rel = "scripts/codebuild-run.sh"
        text = sup.read(rel) + '\n"$aws_bin" iam list-roles --region "$region"\n'
        self.assertEqual(sup.scan_calls(rel, text) - sup.table_pairs(POLICY, rel), {("iam", "list-roles")})
        text = sup.read("scripts/setup/runner-build.sh") if (sup.REPO / "scripts/setup/runner-build.sh").is_file() else ""
        added = sup.scan_calls("scripts/setup/runner-build.sh", text + "\naws secretsmanager get-secret-value --secret-id x\n") - sup.table_pairs(POLICY, "scripts/setup/runner-build.sh")
        self.assertEqual(added, {("secretsmanager", "get-secret-value")})

    def test_the_scan_finds_the_known_calls(self) -> None:
        deploy = sup.scan_calls("scripts/lib/deploy.py")
        for pair in (("sts", "get-caller-identity"), ("ssm", "get-parameter"), ("s3", "cp"), ("s3api", "put-object"), ("ec2", "describe-vpcs"),
                     ("bedrock-agentcore-control", "create-agent-runtime-endpoint"), ("stepfunctions", "list-executions"), ("dynamodb", "get-item"),
                     ("bedrock", "put-model-invocation-logging-configuration"), ("cloudformation", "describe-stacks"), ("ecr", "describe-images")):
            self.assertIn(pair, deploy)
        self.assertEqual(sup.scan_calls("scripts/codebuild-run.sh"),
                         {("s3", "cp"), ("codebuild", "start-build"), ("codebuild", "batch-get-builds"), ("logs", "get-log-events")})
        self.assertIn(("codeartifact", "get-authorization-token"), sup.scan_calls("scripts/scanner_kit_rules.py"))
        self.assertIn(("sts", "assume-role"), sup.scan_calls("scripts/lib/gomod_store.py"))
        self.assertIn(("s3api", "put-object"), sup.scan_calls("scripts/lib/gomod_store.py"))

    def test_the_service_list_covers_the_table(self) -> None:
        for c in POLICY["calls"]:
            self.assertIn(c["service"], sup.KNOWN_SERVICES)


class ActionsCase(unittest.TestCase):
    def setUp(self) -> None:
        need(self)

    def runner_calls(self):
        return [c for c in POLICY["calls"] if not {"local", "open", "role", "guarded"} & set(c)]

    def test_every_action_a_runner_call_needs_is_allowed(self) -> None:
        for c in self.runner_calls():
            self.assertTrue(c["actions"], f"{c['script']} {c['service']} {c['operation']}: name the IAM actions it needs")
            for action in c["actions"]:
                self.assertTrue(sup.is_allowed(POLICY["statements"], action), f"{c['script']} {c['service']} {c['operation']} needs {action}, which no statement allows")

    def test_a_local_call_or_one_made_under_another_role_needs_no_runner_action(self) -> None:
        for c in POLICY["calls"]:
            if {"local", "open", "role"} & set(c):
                self.assertEqual(c["actions"], [], f"{c['script']} {c['service']} {c['operation']}")

    def test_a_guarded_call_is_explained_and_not_allowed(self) -> None:
        guarded = [c for c in POLICY["calls"] if "guarded" in c]
        self.assertTrue(guarded)
        for c in guarded:
            self.assertGreaterEqual(len(c["guarded"]), 40, "say which check stops the call")
            self.assertEqual(c["actions"], [])
            self.assertTrue(c.get("denied"), "name the IAM action the runner is not given")
            for action in c["denied"]:
                self.assertFalse(sup.is_allowed(POLICY["statements"], action), f"{action} is allowed")

    def test_the_gomod_filler_calls_name_the_role(self) -> None:
        roles = {c["role"] for c in POLICY["calls"] if "role" in c}
        self.assertEqual(roles, {"hamh-direct-gomod-filler"})

    def test_the_runner_never_touches_the_toolchain_store(self) -> None:
        """Issue 1188: the toolchain store hamh-<stage>-toolchain-<account> is filled by an operator as hamh-<stage>-toolchain-filler, whose trust leaves the runner
        out. No script of the runner lists, reads or fills it (the Go store statements StageBucketList, BoundaryBuckets, AssumeGomodFiller and BoundaryAssume serve
        deploy.py's store report and gomod-store.sh), and setup.sh --teardown empties it with the caller's own credentials, so no statement names the store or its role."""
        text = sup.POLICY_PATH.read_text(encoding="utf-8")
        self.assertNotIn("toolchain", text)
        self.assertNotIn("toolchain", sup.TEMPLATE_PATH.read_text(encoding="utf-8"))
        for rel in sup.RUNNER_SCRIPTS:
            if (sup.REPO / rel).is_file():
                self.assertNotRegex(sup.read(rel), r"-toolchain-(filler|\{|\$|<)", rel)

    def test_the_platform_actions_are_explained(self) -> None:
        for action, reason in POLICY["platform"].items():
            self.assertGreaterEqual(len(reason), 30, f"{action}: say what CodeBuild itself does with it")
            self.assertTrue(sup.is_allowed(POLICY["statements"], action), f"{action} is not allowed")

    def test_every_allowed_action_is_used_by_a_call_or_by_codebuild(self) -> None:
        needed = {a for c in self.runner_calls() for a in c["actions"]} | set(POLICY["platform"])
        for st in POLICY["statements"]:
            if st["Effect"] != "Allow":
                continue
            for action in sup.as_list(st["Action"]):
                self.assertIn(action, needed, f"{st['Sid']} allows {action}, which no call of the table needs")


class BoundaryCase(unittest.TestCase):
    def setUp(self) -> None:
        need(self)

    def test_the_boundary_covers_every_action_of_the_statements(self) -> None:
        for st in POLICY["statements"]:
            if st["Effect"] != "Allow":
                continue
            for action in sup.as_list(st["Action"]):
                self.assertTrue(sup.is_allowed(POLICY["boundary"], action), f"{st['Sid']}: the boundary does not allow {action}")

    def test_the_boundary_covers_every_resource_of_the_statements_and_names_resources(self) -> None:
        boundary = [s for s in POLICY["boundary"] if s["Effect"] == "Allow"]
        for st in POLICY["statements"]:
            if st["Effect"] != "Allow":
                continue
            for action in sup.as_list(st["Action"]):
                patterns = [r for b in boundary if sup.statement_allows(b, action) for r in sup.as_list(b["Resource"])]
                for res in sup.as_list(st["Resource"]):
                    self.assertTrue(any(sup.pattern_matches(p, res) for p in patterns), f"{st['Sid']}: no boundary statement allows {action} on {res}")
        for b in boundary:
            if sup.as_list(b["Resource"]) == ["*"]:
                self.assertIn("Condition", b, f"{b['Sid']} allows every resource with no condition")
                self.assertTrue(set(sup.as_list(b["Action"])) <= set(POLICY["unscopable"]), b["Sid"])

    def test_the_boundary_is_a_ceiling_that_leaves_out_iam(self) -> None:
        for action in ("iam:CreateRole", "iam:PutRolePolicy", "iam:CreatePolicyVersion", "iam:DeleteRolePermissionsBoundary", "iam:AttachRolePolicy",
                       "organizations:DescribeOrganization", "account:GetContactInformation", "lambda:InvokeFunction", "ec2:RunInstances",
                       "s3:DeleteObject", "s3:PutBucketPolicy", "cloudformation:CreateStack", "cloudformation:DeleteStack"):
            self.assertFalse(sup.is_allowed(POLICY["boundary"], action), f"the boundary allows {action}")

    def test_the_boundary_denies_iam_organizations_and_account(self) -> None:
        for service in ("iam", "organizations", "account"):
            self.assertTrue(any(s["Effect"] == "Deny" and f"{service}:*" in sup.as_list(s["Action"]) for s in POLICY["boundary"]), service)


class DataKeyCase(unittest.TestCase):
    """Issue 1380: the harness table, the research table and the stage bucket are encrypted with the stage data key (alias/hamh-direct-data). A call
    on them needs the IAM action of the call and a KMS action on that key, which the service of the call asks for (kms:ViaService); a grant that holds through
    S3 only left the runner's `dynamodb get-item` of a Run item denied, and the deploy refused with the pin unknown. The KMS statements are read with their
    Condition here (`sup.is_allowed_on`), which `is_allowed` does not read."""

    def setUp(self) -> None:
        need(self)

    def test_i1380_the_list_of_what_the_data_key_encrypts_matches_the_stacks(self) -> None:
        listed = sorted({stack for stack, _, _, _ in DATA_KEY_ENCRYPTS})
        named = sorted(str(p.relative_to(sup.REPO)) for p in (sup.REPO / "infra" / "lib" / "stacks").glob("*.ts") if DATA_KEY_AT_REST in p.read_text(encoding="utf-8"))
        self.assertEqual(named, listed, f"a stack encrypts a resource with `{DATA_KEY_AT_REST}`: add it to DATA_KEY_ENCRYPTS with its service")
        total = sum(p.read_text(encoding="utf-8").count(DATA_KEY_AT_REST) for p in (sup.REPO / "infra" / "lib" / "stacks").glob("*.ts"))
        self.assertEqual(total, len(DATA_KEY_ENCRYPTS), "each resource encrypted with the data key is one row of DATA_KEY_ENCRYPTS")
        # Every other property that sets the data key as the key of a resource is a row of DATA_KEY_OUTSIDE, so a new one is placed in one list or the other.
        found = sorted((str(p.relative_to(sup.REPO)), m.group(1)) for p in (sup.REPO / "infra" / "lib" / "stacks").glob("*.ts")
                       for m in DATA_KEY_PROPERTY.finditer(p.read_text(encoding="utf-8")))
        self.assertEqual(found, sorted([(stack, "kmsMasterKeyId") for stack, _, _, _ in DATA_KEY_ENCRYPTS] + list(DATA_KEY_OUTSIDE)),
                         "a stack sets the data key as the key of a resource: add it to DATA_KEY_ENCRYPTS or DATA_KEY_OUTSIDE")
        config = sup.read("infra/lib/config.ts")
        for stack, name_call, _, arn in DATA_KEY_ENCRYPTS:
            self.assertIn(name_call, sup.read(stack), f"{stack} does not name {name_call}")
            member = name_call.split(".", 1)[1].split("(", 1)[0]
            pattern = NAME_PATTERNS[member]
            self.assertRegex(config, rf"\n  {member}: \(cfg: StageConfig\) => `{re.escape(pattern)}`,", member)
            self.assertIn(pattern.replace("${cfg.prefix}", "hamh-direct").replace("${ACCOUNT}", "{account}"), arn)
        security = sup.read("infra/lib/stacks/security.ts")
        self.assertIn('aliasName: `alias/${p}-data`, targetKeyId: dataKey.ref', security)
        self.assertIn("this.dataKeyArn = dataKey.attrArn;", security)

    def test_i1380_every_runner_call_on_what_the_data_key_encrypts_has_a_grant_through_its_service(self) -> None:
        self.assertEqual(data_key_gaps(POLICY["statements"], POLICY["boundary"]), [])

    def test_i1380_the_template_role_has_the_same_grants(self) -> None:
        role = sup.normalise(TEMPLATE["Resources"]["RunnerRole"]["Properties"]["Policies"][0]["PolicyDocument"]["Statement"])
        boundary = sup.normalise(TEMPLATE["Resources"]["RunnerBoundary"]["Properties"]["PolicyDocument"]["Statement"])
        self.assertEqual(data_key_gaps(role, boundary), [])

    def test_i1380_a_policy_without_the_s3_grant_fails_the_check(self) -> None:
        statements = [s for s in POLICY["statements"] if s["Sid"] != "StageDataKeyThroughS3"]
        gaps = data_key_gaps(statements, POLICY["boundary"])
        for action, kms in (("s3:GetObject", "kms:Decrypt"), ("s3:PutObject", "kms:GenerateDataKey")):
            self.assertTrue(any(g.startswith(f"StageBucketObjects: {action} on arn:{{partition}}:s3:::hamh-direct-harness-{{account}}/") and
                                g.endswith(f"needs {kms} on the data key through s3.{{region}}.amazonaws.com") for g in gaps), gaps)

    def test_i1380_a_kms_grant_through_another_service_or_without_the_alias_does_not_count(self) -> None:
        read = {"Sid": "ReadHarness", "Effect": "Allow", "Action": "dynamodb:GetItem", "Resource": "arn:{partition}:dynamodb:{region}:{account}:table/hamh-direct-harness"}
        through_s3 = {"Sid": "Key", "Effect": "Allow", "Action": "kms:Decrypt", "Resource": "arn:{partition}:kms:{region}:{account}:key/*",
                      "Condition": {"StringEquals": {"kms:ViaService": "s3.{region}.amazonaws.com"}, "ForAnyValue:StringEquals": {"kms:ResourceAliases": DATA_KEY_ALIAS}}}
        no_alias = {"Sid": "Key", "Effect": "Allow", "Action": "kms:Decrypt", "Resource": "arn:{partition}:kms:{region}:{account}:key/*",
                    "Condition": {"StringEquals": {"kms:ViaService": "dynamodb.{region}.amazonaws.com"}}}
        good = {"Sid": "Key", "Effect": "Allow", "Action": "kms:Decrypt", "Resource": "arn:{partition}:kms:{region}:{account}:key/*",
                "Condition": {"StringEquals": {"kms:ViaService": "dynamodb.{region}.amazonaws.com"}, "ForAnyValue:StringEquals": {"kms:ResourceAliases": DATA_KEY_ALIAS}}}
        denied = {"Sid": "NoKey", "Effect": "Deny", "Action": "kms:*", "Resource": "*"}
        for name, key in (("through s3", [through_s3]), ("no alias", [no_alias]), ("denied", [good, denied]), ("none", [])):
            with self.subTest(name=name):
                self.assertEqual(len(data_key_gaps([read, *key], POLICY["boundary"])), 1)
        self.assertEqual(data_key_gaps([read, good], POLICY["boundary"]), [])

    def test_i1380_a_wildcard_data_plane_action_on_an_encrypted_resource_is_checked_too(self) -> None:
        # A later statement that grants `dynamodb:*` or `s3:Get*` on what the data key encrypts, with no KMS grant, is a gap, as the exact
        # action names are.
        table = "arn:{partition}:dynamodb:{region}:{account}:table/hamh-direct-harness"
        bucket = "arn:{partition}:s3:::hamh-direct-harness-{account}/*"
        for action, res in (("dynamodb:*", table), ("s3:Get*", bucket)):
            with self.subTest(action=action):
                wild = {"Sid": "Wild", "Effect": "Allow", "Action": action, "Resource": res}
                gaps = data_key_gaps([wild], POLICY["boundary"])
                self.assertTrue(gaps, f"TRIGGER PRESENT: {action} on {res} with no kms grant is no gap")
                self.assertTrue(all(g.startswith("Wild: ") and ("needs kms:Decrypt" in g or "needs kms:GenerateDataKey" in g) for g in gaps), gaps)

    def test_i1380_the_boundary_allows_the_kms_actions_on_the_data_key(self) -> None:
        boundary = [s for s in POLICY["boundary"] if s["Sid"] != "BoundaryDataKey"]
        gaps = data_key_gaps(POLICY["statements"], boundary)
        self.assertTrue(gaps)
        self.assertTrue(all(g.endswith("which the boundary does not allow") for g in gaps), gaps)
        for st in POLICY["statements"]:
            for kms in (a for a in sup.as_list(st["Action"]) if st["Effect"] == "Allow" and a.startswith("kms:")):
                with self.subTest(sid=st["Sid"], action=kms):
                    context = {"kms:ViaService": sup.as_list((st.get("Condition") or {}).get("StringEquals", {}).get("kms:ViaService")), "kms:ResourceAliases": [DATA_KEY_ALIAS]}
                    for via in context["kms:ViaService"]:
                        self.assertTrue(sup.is_allowed_on(POLICY["boundary"], kms, data_key_arn(), {**context, "kms:ViaService": via}), f"{st['Sid']}: {kms} through {via}")


class TemplateAgreementCase(unittest.TestCase):
    def setUp(self) -> None:
        need(self)
        if not sup.TEMPLATE_PATH.is_file():
            self.fail("infra/setup-runner.yaml does not exist")

    def runner_policy_statements(self):
        role = TEMPLATE["Resources"]["RunnerRole"]["Properties"]
        policies = role["Policies"]
        self.assertEqual(len(policies), 1)
        return policies[0]["PolicyDocument"]["Statement"]

    def boundary_statements(self):
        return TEMPLATE["Resources"]["RunnerBoundary"]["Properties"]["PolicyDocument"]["Statement"]

    def test_the_role_policy_is_the_policy_file(self) -> None:
        self.assertEqual(sup.canonical_statements(self.runner_policy_statements()), sup.canonical_statements(POLICY["statements"]))

    def test_the_boundary_is_the_boundary_of_the_file(self) -> None:
        self.assertEqual(sup.canonical_statements(self.boundary_statements()), sup.canonical_statements(POLICY["boundary"]))


if __name__ == "__main__":
    unittest.main()
