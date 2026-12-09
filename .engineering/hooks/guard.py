#!/usr/bin/env python3
"""engineering-team guard (v0.5).

Hook mode (no arguments): reads one hook event as JSON on stdin and answers allow, ask or deny
in the format of the surface that called it (Grok Build / Cursor, Claude Code, Grok Build TUI).

Helper modes, used by the kit's scripts:
  guard.py level <repo>                 effective autonomy level and why
  guard.py gate <repo> [branch]         intent/spec approval gate for a task branch (exit 1 = closed)
  guard.py check-command <cwd> <cmd>    run the shell rules on one command (prints allow|ask|deny)
  guard.py approval <repo> intent|spec [slug]   is the artifact approved, and by which method (exit 1 = no)
  guard.py chat-allowed <repo>          is chat approval (method B) switched on for this project (exit 1 = no)

Approval methods (docs/GITHUB.md): A) the exact file is on <remote>/main, merged through a GitHub PR
(default, always on); C) eng-approve in the human's terminal (always on); B) the owner's words in Grok
Bot chat recorded in .engineering/approvals.log (only when autonomy.yaml on main enables it).

What it enforces (only where a hook actually runs):
  - merges: denied at autonomy L0; at L1-L3 allowed only when machine-checkable conditions hold
  - pushes to main/master, force-push without lease, --mirror/--all, --no-verify, hook bypasses
  - commits on main/master, and (when gates.intent_approval is human) commits for a task whose
    intent.md, and spec.md when the risk needs it, has no valid human approval
  - writes to protected paths (autonomy file, approvals, hooks, check scripts, run logs, .git/)
  - reading .env files, printing the environment, rm -rf of / or ~
  - deploy and publish commands: ask (or deny where the surface cannot ask)
Indirection it follows: bash -c / sh -c / eval strings, $(...) and backticks, variables set in the
same command, shell aliases defined in the same command, git aliases (-c alias.* and configured),
gh aliases, local shell scripts it can read, inline python/node/perl/ruby code (text scan).
It cannot see what a compiled program or a script fetched at run time will do. See docs/GUARD.md.
"""
import datetime
import hashlib
import json
import os
import re
import shlex
import subprocess
import sys

MAX_DEPTH = 5
BRANCH_PREFIX_DEFAULT = "eng/"
MAIN_BRANCHES = ("main", "master")
RISK_CLASSES = ("new-architecture", "migration", "security", "money", "public-api")
ONE_WAY_CLASSES = ("migration", "money")  # never auto-merged at any level

LEVEL_DEFAULTS = {
    1: {"max_lines": 200, "max_files": 10},
    2: {"max_lines": 600, "max_files": 25},
    3: {"max_lines": 1500, "max_files": 60},
}

# Paths an agent may never write through the shell or an edit tool (relative to the repo root).
PROTECTED_PREFIXES = (
    ".engineering/autonomy.yaml",
    ".engineering/incidents.log",
    ".engineering/project.yaml",
    ".engineering/state/",
    ".engineering/hooks/",
    ".engineering/check.sh",
    ".engineering/round.sh",
    ".engineering/runlog.sh",
    ".engineering/scope.sh",
    ".engineering/watch.sh",
    ".engineering/autonomy.sh",
    ".engineering/chat-approve.sh",
    ".engineering/approvals.log",
    ".cursor/hooks.json",
    ".cursor/hooks/",
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".grok/settings.json",
    ".grok/hooks.json",
    ".git/",
    ".github/workflows/",
    ".github/CODEOWNERS",
    "CODEOWNERS",
    "docs/CODEOWNERS",
)
PROTECTED_REGEX = (re.compile(r"^\.engineering/work/[^/]+/run\.log$"),)
# Written only by the kit's scripts, but committed with the task like any artifact.
SCRIPT_WRITTEN = PROTECTED_REGEX + (re.compile(r"^\.engineering/approvals\.log$"),)
PROTECTED_HOME = (
    ".gitconfig",
    ".config/git/config",
    ".config/gh/config.yml",
    ".engineering-team",
)
# Paths that make a PR "never auto-merge" at every level.
NEVER_AUTO_MERGE = PROTECTED_PREFIXES + (
    ".github/workflows/",
    ".cursor/",
    ".claude/",
    ".grok/",
    "AGENTS.md",
    "CLAUDE.md",
    "REVIEW.md",
)
TEST_PATH = re.compile(r"(^|/)(tests?|spec|__tests__)/|(_test|\.test|\.spec|_spec)\.[A-Za-z]+$|(^|/)test_[^/]*\.py$")
ARTIFACT_PATH = re.compile(r"^(\.engineering/work/[^/]+/[^/]+|docs/(intent|spec|plan)\.md|docs/decisions\.tsv)$")
DRAFT_MARK = re.compile(r"^Status:\s*draft\b", re.M | re.I)
PLACEHOLDER = re.compile(r"<short title>|<testable statement>|^TODO[: ]", re.M)
TIERS = {"low": 0, "medium": 1, "high": 2}
ENV_FILE = re.compile(r"(^|/)\.env(\.[A-Za-z0-9_-]+)?$")
ENV_OK = re.compile(r"\.env\.(example|sample|template)$")

KNOWN_GIT = set("""add am annotate apply archive bisect blame branch bundle cat-file check-attr check-ignore
check-mailmap checkout checkout-index cherry cherry-pick citool clean clone column commit commit-graph
commit-tree config count-objects credential describe diagnose diff diff-files diff-index diff-tree difftool
fetch fetch-pack filter-branch fmt-merge-msg for-each-ref for-each-repo format-patch fsck gc get-tar-commit-id
grep gui hash-object help hook index-pack init instaweb interpret-trailers log ls-files ls-remote ls-tree
mailinfo mailsplit maintenance merge merge-base merge-file merge-index merge-tree mktag mktree mv name-rev
notes pack-objects pack-refs patch-id prune prune-packed pull push range-diff read-tree rebase reflog remote
repack replace request-pull rerere reset restore rev-list rev-parse revert rm send-email shortlog show
show-branch show-index show-ref sparse-checkout stash status stripspace submodule switch symbolic-ref tag
unpack-file unpack-objects update-index update-ref update-server-info var verify-commit verify-pack
verify-tag version whatchanged worktree write-tree lfs""".split())
KNOWN_GH = set("""alias api attestation auth browse cache co codespace completion config extension gist gpg-key
help issue label org pr project release repo ruleset run search secret ssh-key status variable workflow
copilot preview agent-task""".split())
SHELLS = {"bash", "sh", "zsh", "dash", "ksh", "fish", "mksh", "ash"}
CODE_RUNNERS = {"python", "python3", "python2", "node", "nodejs", "perl", "ruby", "deno", "bun", "php", "osascript"}
WRAPPERS = {"command", "builtin", "exec", "nohup", "time", "nice", "stdbuf", "unbuffer", "sudo", "doas",
            "caffeinate", "chronic", "ionice", "setsid", "flock", "watch", "script"}
WRITERS = {"cp", "mv", "rm", "tee", "touch", "ln", "chmod", "chown", "chgrp", "truncate", "dd", "install",
           "rsync", "unlink", "rmdir", "shred", "patch", "mkdir", "ed", "ex", "vi", "vim", "nvim", "nano"}
SECRET_READERS = {"cat", "less", "more", "head", "tail", "bat", "nl", "strings", "base64", "cp", "scp", "xxd", "od"}
DEPLOY_CLIS = {"aws", "gcloud", "az", "eb", "heroku", "serverless", "sls", "cdk", "sam", "wrangler", "firebase",
               "railway", "render", "kamal", "cap", "ansible-playbook", "doctl", "vercel", "netlify", "fly", "flyctl"}
DEPLOY_WORDS = {"deploy", "publish", "release", "up", "apply", "rollout", "promote"}
OLD_DEPLOY_RE = re.compile(
    r"(npm|pnpm|yarn|bun)\s+publish|cargo\s+publish|gem\s+push|twine\s+upload|poetry\s+publish|uv\s+publish|"
    r"terraform\s+(apply|destroy)|pulumi\s+(up|destroy)|vercel\s.*--prod|netlify\s+deploy.*--prod|"
    r"fly(ctl)?\s+deploy|kubectl\s+(apply|delete|rollout)|helm\s+(install|upgrade|uninstall)|"
    r"(deploy|release)\S*\s.*(prod|production)|(prod|production)\S*\s.*deploy|deploy[:._-]prod", re.I)


class Deny(Exception):
    pass


# ---------------------------------------------------------------- small helpers

def run(args, cwd=None, timeout=20):
    try:
        p = subprocess.run(args, cwd=cwd or None, capture_output=True, text=True, timeout=timeout)
        return p.returncode, p.stdout, p.stderr
    except Exception as e:  # missing binary, timeout, bad cwd
        return 127, "", str(e)


def git(cwd, *args):
    rc, out, _ = run(["git", "-C", cwd or ".", *args], timeout=10)
    return out.strip() if rc == 0 else None


def repo_root(cwd):
    return git(cwd, "rev-parse", "--show-toplevel")


def common_dir(root):
    d = git(root, "rev-parse", "--git-common-dir")
    if d is None:
        return None
    return d if os.path.isabs(d) else os.path.normpath(os.path.join(root, d))


def current_branch(cwd):
    return git(cwd, "symbolic-ref", "--short", "-q", "HEAD") or ""


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return f.read()
    except OSError:
        return None


def sha256_file(path):
    try:
        with open(path, "rb") as f:
            return hashlib.sha256(f.read()).hexdigest()
    except OSError:
        return None


def yaml_value(text, key, default=None):
    if not text:
        return default
    m = re.search(r"^\s*" + re.escape(key) + r":\s*\"?([^\"#\n]*?)\"?\s*(#.*)?$", text, re.M)
    return m.group(1).strip() if m and m.group(1).strip() != "" else default


def project_yaml(root):
    return read(os.path.join(root, ".engineering", "project.yaml")) or ""


def branch_prefix(root):
    return yaml_value(project_yaml(root), "branch_prefix", BRANCH_PREFIX_DEFAULT)


def rel_to_root(root, path, cwd):
    if not root:
        return None
    p = os.path.expanduser(path)
    if not os.path.isabs(p):
        p = os.path.join(cwd or root, p)
    p = os.path.normpath(p)
    real_root = os.path.realpath(root)
    for candidate in (p, os.path.realpath(p)):
        for r in (root, real_root):
            if candidate == r:
                return "."
            if candidate.startswith(r.rstrip("/") + "/"):
                return candidate[len(r.rstrip("/")) + 1:]
    return None


MANAGED = re.compile(r"^\.engineering/((check|round|runlog|scope|watch|autonomy|chat-approve)\.sh|hooks/guard(\.py|-shell\.sh|-legacy\.sh)|evals/run\.sh)$")


def trusted_script(path, cwd):
    """Kit-managed scripts: agents cannot change them (protected), so the guard does not re-read them."""
    p = os.path.normpath(os.path.join(cwd, os.path.expanduser(path)))
    root = repo_root(os.path.dirname(p) if os.path.isdir(os.path.dirname(p)) else cwd)
    rel = rel_to_root(root, p, cwd) if root else None
    if rel and MANAGED.match(rel):
        return True
    k = kit_dir()
    rp = os.path.realpath(p)
    return bool(k and rp.startswith(k + "/") and os.path.basename(rp) != "approve.sh")


def kit_dir():
    link = os.path.expanduser("~/.engineering-team")
    return os.path.realpath(link) if os.path.exists(link) else None


def protected(path, cwd, root):
    """Return a reason string if writing `path` is forbidden for agents, else None."""
    if not path or path.startswith("-"):
        return None
    p = path.split("=", 1)[1] if path.startswith(("of=", "--output=")) else path
    rel = rel_to_root(root, p, cwd) if root else None
    if rel and rel != ".":
        for pre in PROTECTED_PREFIXES:
            if rel == pre.rstrip("/") or (pre.endswith("/") and rel.startswith(pre)):
                return rel
        for rx in PROTECTED_REGEX:
            if rx.search(rel):
                return rel
        if "/.git/" in "/" + rel + "/" and rel.split("/")[0] == ".git":
            return rel
    absp = os.path.normpath(os.path.join(cwd or os.getcwd(), os.path.expanduser(p)))
    home = os.path.expanduser("~")
    for h in PROTECTED_HOME:
        hp = os.path.join(home, h)
        if absp == hp or absp.startswith(hp + "/"):
            return "~/" + h
    k = kit_dir()
    if k and (os.path.realpath(absp) == k or os.path.realpath(absp).startswith(k + "/")):
        return "engineering-team kit"
    if "/.git/" in absp + "/" and re.search(r"/\.git(/|$)", absp):
        return absp
    return None


# ---------------------------------------------------------------- approvals, gates, autonomy

def approvals_dir(root):
    c = common_dir(root)
    return os.path.join(c, "eng-approvals") if c else None


def task_artifacts(root, slug):
    """(approval key, intent path, spec path) for a task slug, greenfield-aware."""
    phase = yaml_value(project_yaml(root), "phase", "active")
    if phase == "greenfield":
        return "project", os.path.join(root, "docs", "intent.md"), os.path.join(root, "docs", "spec.md")
    w = os.path.join(root, ".engineering", "work", slug)
    return slug, os.path.join(w, "intent.md"), os.path.join(w, "spec.md")


def main_refs(root):
    """(branch name, refs) for main: the GitHub copy (<remote>/main) first, then the local branch."""
    remote = yaml_value(project_yaml(root), "github_remote", "origin")
    for b in MAIN_BRANCHES:
        refs = [r for r in ("refs/remotes/%s/%s" % (remote, b), "refs/heads/" + b)
                if git(root, "rev-parse", "--verify", "-q", r)]
        if refs:
            return b, refs
    return None, []


def autonomy_copies(root):
    base, refs = main_refs(root)
    return base, [(r, git(root, "show", "%s:.engineering/autonomy.yaml" % r)) for r in refs]


def approval_settings(root):
    """Method B is on only when every copy of main (local and GitHub) enables it; the strictest tier wins."""
    _, copies = autonomy_copies(root)
    texts = [t for _, t in copies]
    chat = bool(texts) and all(t and (yaml_value(t, "chat_approval", "disabled") or "").lower() == "enabled"
                               for t in texts)
    tier = min((TIERS.get((yaml_value(t, "chat_approval_max_risk_tier", "low") or "low").lower(), 0)
                for t in texts if t), default=0)
    verify = any(t and yaml_value(t, "approval_github_verify", "false") == "true" for t in texts)
    return {"chat": chat, "chat_max_tier": tier, "gh_verify": verify}


def project_tier(root):
    base, refs = main_refs(root)
    tiers = [yaml_value(project_yaml(root), "risk_tier", "medium")]
    for r in refs:
        tiers.append(yaml_value(git(root, "show", "%s:.engineering/project.yaml" % r) or "", "risk_tier", "medium"))
    return max(TIERS.get((t or "medium").lower(), 1) for t in tiers)


def not_ready(text):
    if text is None:
        return "not found"
    if DRAFT_MARK.search(text):
        return "still marked Status: draft"
    if PLACEHOLDER.search(text):
        return "still has template placeholders"
    return None


def github_approval(root, artifact):
    """Method A: the exact artifact is on <remote>/main. Under branch protection only a merged PR puts it there."""
    _, refs = main_refs(root)
    remote_refs = [r for r in refs if r.startswith("refs/remotes/")]
    rel = os.path.relpath(artifact, root)
    if not remote_refs:
        return False, "no GitHub copy of main in this clone (no %s/main; push the repo and git fetch)" % (
            yaml_value(project_yaml(root), "github_remote", "origin"))
    ref = remote_refs[0]
    on_main = git(root, "rev-parse", "-q", "--verify", "%s:%s" % (ref, rel))
    if not on_main:
        return False, "%s is not on %s (merge its approval PR, then git fetch)" % (rel, ref[len("refs/remotes/"):])
    here = git(root, "hash-object", "--", artifact)
    if here != on_main:
        return False, "%s differs from the copy on %s (edited after the merge, or not fetched)" % (
            rel, ref[len("refs/remotes/"):])
    bad = not_ready(git(root, "show", "%s:%s" % (ref, rel)))
    if bad:
        return False, "%s on %s is %s" % (rel, ref[len("refs/remotes/"):], bad)
    if approval_settings(root)["gh_verify"]:
        base = ref.rsplit("/", 1)[1]
        rc, out, err = run(["gh", "api", "repos/{owner}/{repo}/contents/%s?ref=%s" % (rel, base), "--jq", ".sha"],
                           cwd=root)
        if rc != 0 or out.strip() != on_main:
            return False, "GitHub does not confirm %s on %s (%s)" % (rel, base, (err or out).strip()[:80] or "mismatch")
    return True, "merged on GitHub (%s matches %s)" % (rel, ref[len("refs/remotes/"):])


def tty_approval(root, key, kind, artifact):
    """Method C: eng-approve in the human's terminal, hash recorded in the git common dir."""
    d = approvals_dir(root)
    if not d:
        return False, "not a git repository"
    rec = read(os.path.join(d, "%s.%s" % (key, kind)))
    if rec is None:
        return False, "no human approval recorded for %s %s" % (kind, key)
    want = yaml_value(rec, "sha256")
    have = sha256_file(artifact)
    if have is None:
        return False, "%s not found" % os.path.relpath(artifact, root)
    if want != have:
        return False, "%s changed after it was approved" % os.path.relpath(artifact, root)
    return True, "approved by %s in a terminal" % yaml_value(rec, "approved_by", "?")


def chat_allowed(root):
    s = approval_settings(root)
    if not s["chat"]:
        return False, "chat approval (method B) is off: autonomy.yaml on main does not say chat_approval: enabled"
    names = {v: k for k, v in TIERS.items()}
    if project_tier(root) > s["chat_max_tier"]:
        return False, "chat approval is allowed only up to risk_tier %s" % names[s["chat_max_tier"]]
    return True, "chat approval enabled up to risk_tier %s" % names[s["chat_max_tier"]]


def chat_approval(root, key, kind, artifact):
    """Method B: a line written by chat-approve.sh. Relies on the agent reporting the chat truthfully."""
    ok, why = chat_allowed(root)
    if not ok:
        return False, why
    have = sha256_file(artifact)
    last = None
    for line in (read(os.path.join(root, ".engineering", "approvals.log")) or "").splitlines():
        f = line.split("\t")
        if len(f) >= 7 and not line.startswith("#") and f[1] == kind and f[2] == key:
            last = f
    if not last or last[4] != "chat":
        return False, "no chat approval recorded for %s %s" % (kind, key)
    if last[3] != have:
        return False, "%s changed after the chat approval" % os.path.relpath(artifact, root)
    return True, "approved by %s in chat (message %s)" % (last[5], last[6])


def approval_ok(root, key, kind, artifact):
    """Any of the three methods. The reason names what is missing when none holds."""
    if sha256_file(artifact) is None:
        return False, "%s not found" % os.path.relpath(artifact, root)
    reasons = []
    for f in (lambda: github_approval(root, artifact), lambda: tty_approval(root, key, kind, artifact),
              lambda: chat_approval(root, key, kind, artifact)):
        ok, why = f()
        if ok:
            return True, why
        reasons.append(why)
    return False, "; ".join(reasons)


def spec_classes(text):
    if not text:
        return []
    sec = re.split(r"^## Risk classes", text, flags=re.M)
    if len(sec) < 2:
        return []
    body = re.split(r"^## ", sec[1], flags=re.M)[0]
    return [c for c in re.findall(r"^\s*-\s*\[[xX]\]\s*([a-z-]+)", body, re.M) if c in RISK_CLASSES]


def spec_needed(root, spec_text):
    y = project_yaml(root)
    if yaml_value(y, "risk_tier") == "high" or yaml_value(y, "spec_approval") == "true":
        return True
    return bool(spec_classes(spec_text))


def gate(root, branch, files=None):
    """Return (open, reason). Closed gate means an agent may not commit code for this task."""
    y = project_yaml(root)
    if yaml_value(y, "intent_approval") != "human":
        return True, "intent gate off (gates.intent_approval is not human)"
    if files is not None and files and all(ARTIFACT_PATH.match(f) for f in files):
        return True, "only task artifacts change"
    prefix = branch_prefix(root)
    if not branch.startswith(prefix) or len(branch) <= len(prefix):
        return False, ("agent commits go on a %s<task-slug> branch so the gate can find the task's intent.md "
                       "(current branch: %s)" % (prefix, branch or "detached HEAD"))
    slug = branch[len(prefix):].split("/")[0]
    key, intent, spec = task_artifacts(root, slug)
    ok, why = approval_ok(root, key, "intent", intent)
    if not ok:
        return False, ("intent not approved for '%s': %s. The human merges a PR that holds only %s on GitHub, "
                       "or runs: eng-approve intent %s" % (slug, why, os.path.relpath(intent, root),
                                                          "" if key == "project" else slug))
    if spec_needed(root, read(spec)):
        ok, why = approval_ok(root, key, "spec", spec)
        if not ok:
            return False, ("spec approval (H2) needed for '%s': %s. The human merges a PR that holds only %s on "
                           "GitHub, or runs: eng-approve spec %s" % (slug, why, os.path.relpath(spec, root),
                                                                    "" if key == "project" else slug))
    return True, "approved"


def level_of(text):
    lv = (yaml_value(text, "level", "L0") or "L0").upper()
    m = re.fullmatch(r"L([0-3])", lv)
    return (int(m.group(1)) if m else 0), lv


def effective_level(root):
    """(level int, info dict). Reads the autonomy file from main (the GitHub copy and the local branch; the
    lower level wins), never the working tree."""
    base, copies = autonomy_copies(root)
    info = {"base": base, "configured": "L0", "since": None, "reasons": []}
    if not copies or any(not t for _, t in copies):
        missing = [r for r, t in copies if not t] or ["main/master"]
        info["reasons"].append("no .engineering/autonomy.yaml on %s: L0" % ", ".join(missing))
        return 0, info
    ranked = sorted(copies, key=lambda c: level_of(c[1])[0])
    ref, text = ranked[0]
    if len({level_of(t)[0] for _, t in copies}) > 1:
        info["reasons"].append("copies of main disagree (%s): using the lower" % ", ".join(
            "%s says %s" % (r.replace("refs/heads/", "").replace("refs/remotes/", ""), level_of(t)[1]) for r, t in copies))
    level, lv = level_of(text)
    if not re.fullmatch(r"L[0-3]", lv):
        info["reasons"].append("unreadable level '%s': L0" % lv)
        return 0, info
    info["configured"] = "L%d" % level
    since = yaml_value(text, "since")
    info["since"] = since
    for n, d in LEVEL_DEFAULTS.items():
        info["L%d" % n] = {
            "max_lines": int(yaml_value(text, "l%d_max_lines" % n, d["max_lines"])),
            "max_files": int(yaml_value(text, "l%d_max_files" % n, d["max_files"])),
        }
    c = common_dir(root)
    inc = read(os.path.join(c, "eng-incidents.log")) if c else None
    if level > 0 and inc:
        recent = [l for l in inc.splitlines() if l.strip() and not l.startswith("#")
                  and (since is None or l.split("\t")[0][:len(since)] >= since)]
        if recent:
            info["reasons"].append("%d incident(s) recorded since %s: dropped to L0 until a human sets the level again"
                                   % (len(recent), since or "the level was set"))
            return 0, info
    return level, info


def run_log_text(root, slug, head_ref=None, head_sha=None):
    rel = ".engineering/work/%s/run.log" % slug
    for ref in (head_sha, head_ref and "origin/" + head_ref, head_ref):
        if ref:
            out = git(root, "show", "%s:%s" % (ref, rel))
            if out:
                return out
    return read(os.path.join(root, rel))


def last_verify(log):
    last = None
    for line in (log or "").splitlines():
        f = line.split("\t")
        if len(f) >= 7 and f[1] == "VERIFY":
            last = (f[4], f[6])
    return last


def merge_policy(args, cwd, root):
    if not root:
        raise Deny("merging outside a git repository with the engineering-team guard.")
    for a in args:
        if a in ("--admin", "--auto") or a.startswith("--admin=") or a.startswith("--auto="):
            raise Deny("gh pr merge %s skips the checks at merge time. A human does that." % a)
    level, info = effective_level(root)
    if level == 0:
        raise Deny("merging is a human step at autonomy L0 (%s)." % "; ".join(
            info["reasons"] or ["level L0 in .engineering/autonomy.yaml on %s" % info["base"]]))
    sel = [a for a in args if not a.startswith("-")]
    q = ["gh", "pr", "view"] + sel[:1] + ["--json",
         "number,headRefName,headRefOid,baseRefName,isDraft,additions,deletions,changedFiles,files,statusCheckRollup"]
    rc, out, err = run(q, cwd=cwd)
    if rc != 0:
        raise Deny("autonomy L%d: could not read the PR with gh (%s). Without facts the merge stays human."
                   % (level, (err or out).strip()[:120]))
    try:
        pr = json.loads(out)
    except ValueError:
        raise Deny("autonomy L%d: gh returned unreadable PR data." % level)
    fails = []
    lim = info["L%d" % level]
    head = pr.get("headRefName") or ""
    prefix = branch_prefix(root)
    slug = head[len(prefix):].split("/")[0] if head.startswith(prefix) else ""
    if pr.get("isDraft"):
        fails.append("PR is a draft")
    if pr.get("baseRefName") != info["base"]:
        fails.append("base is %s, autonomy covers %s only" % (pr.get("baseRefName"), info["base"]))
    if not slug:
        fails.append("head branch %s is not %s<task>" % (head, prefix))
    checks = pr.get("statusCheckRollup") or []
    if not checks:
        fails.append("no CI result on the PR")
    for c in checks:
        concl = (c.get("conclusion") or c.get("state") or "").upper()
        if concl not in ("SUCCESS", "NEUTRAL", "SKIPPED"):
            fails.append("CI %s is %s" % (c.get("name") or c.get("context") or "check", concl or c.get("status")))
    lines = int(pr.get("additions") or 0) + int(pr.get("deletions") or 0)
    if lines > lim["max_lines"]:
        fails.append("%d changed lines > L%d limit %d" % (lines, level, lim["max_lines"]))
    if int(pr.get("changedFiles") or 0) > lim["max_files"]:
        fails.append("%s files > L%d limit %d" % (pr.get("changedFiles"), level, lim["max_files"]))
    files = pr.get("files") or []
    if int(pr.get("changedFiles") or 0) > len(files):
        fails.append("gh listed only %d of %s files" % (len(files), pr.get("changedFiles")))
    for f in files:
        p = f.get("path", "")
        if any(p == n.rstrip("/") or p.startswith(n) for n in NEVER_AUTO_MERGE):
            fails.append("%s is never auto-merged" % p)
        if level == 1 and TEST_PATH.search(p) and int(f.get("deletions") or 0) > 0:
            fails.append("L1 does not auto-merge edits to existing tests (%s)" % p)
    if slug:
        ok, why = gate(root, head) if yaml_value(project_yaml(root), "intent_approval") == "human" else (True, "")
        if not ok:
            fails.append(why)
        log = run_log_text(root, slug, head, pr.get("headRefOid"))
        lv = last_verify(log)
        sha = pr.get("headRefOid") or ""
        if not lv or lv[0] != "PASS":
            fails.append("no verifier PASS as the last VERIFY entry in .engineering/work/%s/run.log" % slug)
        elif not (sha.startswith(lv[1]) or lv[1].startswith(sha[:7])):
            changed = git(root, "diff", "--name-only", lv[1], sha)
            if changed is None:
                fails.append("verifier PASS is for %s, cannot compare it with head %s" % (lv[1], sha[:12]))
            elif any(not l.startswith(".engineering/work/%s/" % slug) for l in changed.splitlines() if l):
                fails.append("code changed after the verifier PASS at %s" % lv[1])
        spec = git(root, "show", "%s:.engineering/work/%s/spec.md" % (sha, slug)) if sha else None
        if spec is None:
            spec = read(os.path.join(root, ".engineering", "work", slug, "spec.md"))
        classes = spec_classes(spec)
        main_yaml = git(root, "show", "%s:.engineering/project.yaml" % info["base"]) or ""
        tiers = {yaml_value(main_yaml, "risk_tier", "medium"), yaml_value(project_yaml(root), "risk_tier", "medium")}
        if level == 1 and "high" in tiers:
            fails.append("L1 does not auto-merge in a risk_tier high project")
        if classes and level < 3:
            fails.append("risk classes %s need L3" % ",".join(classes))
        one_way = [c for c in classes if c in ONE_WAY_CLASSES]
        if one_way:
            fails.append("one-way door (%s) is never auto-merged" % ",".join(one_way))
        if classes and level == 3:
            _, _, specp = task_artifacts(root, slug)
            ok, why = approval_ok(root, task_artifacts(root, slug)[0], "spec", specp)
            if not ok:
                fails.append("L3 needs the human spec approval: " + why)
    if fails:
        raise Deny("autonomy L%d does not allow this merge: %s." % (level, "; ".join(dict.fromkeys(fails))))
    return "allowed by autonomy L%d (%d lines, verifier PASS, CI green)" % (level, lines)


# ---------------------------------------------------------------- shell analysis

SEPARATORS = {";", "&&", "||", "|", "&", "(", ")", "|&", ";;", "\n"}
REDIRECTS = {">", ">>", ">|", "&>", "&>>", "<", "<<", "<<<", ">&", "<&", "<>"}


def extract_substitutions(text):
    """Inner commands of $(...), <(...), >(...) and backticks."""
    inner = []
    i = 0
    while i < len(text):
        if text.startswith("$(", i) or text.startswith("<(", i) or text.startswith(">(", i):
            depth, j = 1, i + 2
            while j < len(text) and depth:
                if text[j] == "(":
                    depth += 1
                elif text[j] == ")":
                    depth -= 1
                j += 1
            inner.append(text[i + 2:j - 1])
            i = j
            continue
        if text[i] == "`":
            j = text.find("`", i + 1)
            if j > i:
                inner.append(text[i + 1:j])
                i = j + 1
                continue
        i += 1
    return inner


def tokenize(text):
    # Drop full-line comments (a shebang too) before lines are joined; trailing comments stay as
    # harmless extra words, which can only make the guard stricter.
    text = "\n".join(l for l in text.split("\n") if not l.lstrip().startswith("#"))
    lx = shlex.shlex(text.replace("\\\n", " ").replace("\n", " ; "), posix=True, punctuation_chars=";&|()<>")
    lx.whitespace_split = True
    lx.commenters = ""
    try:
        return list(lx)
    except ValueError:  # unbalanced quotes: fall back to a crude split
        return re.sub(r"['\"]", " ", text).replace("\n", " ; ").split()


class Analyzer:
    def __init__(self, cwd, event):
        self.cwd0 = cwd
        self.event = event
        self.asks = []
        self.notes = []
        self.saw_merge = False
        self.saw_push = False

    # entry
    def analyze(self, text, cwd, depth=0, vars_=None, aliases=None):
        if depth > MAX_DEPTH:
            raise Deny("command nests shells too deep for the guard to read.")
        for inner in extract_substitutions(text):
            self.analyze(inner, cwd, depth + 1, dict(vars_ or {}), dict(aliases or {}))
        vars_ = dict(vars_ or {})
        aliases = dict(aliases or {})
        toks = tokenize(text)
        seg, prev_sep = [], None
        state = {"cwd": cwd}
        for t in toks + [";"]:
            if t in SEPARATORS:
                if seg:
                    self.simple(seg, state, depth, vars_, aliases, piped=(prev_sep in ("|", "|&")))
                seg, prev_sep = [], t
            else:
                seg.append(t)

    def subst(self, tok, vars_):
        def rep(m):
            name = m.group(1) or m.group(2)
            return vars_.get(name, m.group(0))
        return re.sub(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)", rep, tok)

    def simple(self, seg, state, depth, vars_, aliases, piped):
        cwd = state["cwd"]
        root = repo_root(cwd)
        argv, redirs, i = [], [], 0
        while i < len(seg):
            t = seg[i]
            if t in REDIRECTS or re.fullmatch(r"\d*(>>?|>&|<&?|&>>?|>\|)", t):
                if i + 1 < len(seg) and t not in (">&", "<&") and not re.fullmatch(r"\d*(>&|<&)", t):
                    redirs.append((t, self.subst(seg[i + 1], vars_)))
                i += 2
                continue
            v = self.subst(t, vars_)
            if "$" in t and v != t and re.search(r"\s", v):
                argv.extend(v.split())  # unquoted expansion word-splits; splitting quoted ones too only makes the guard stricter
            else:
                argv.append(v)
            i += 1
        for op, target in redirs:
            if ">" in op:
                r = protected(target, cwd, root)
                if r:
                    raise Deny("writing %s is a human step (protected path)." % r)
        # leading assignments
        while argv and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=.*", argv[0]):
            k, v = argv[0].split("=", 1)
            vars_[k] = v
            argv = argv[1:]
        while argv and argv[0] in ("{", "}", "!", "then", "do", "else", "if", "while", "until", "elif", "fi", "done"):
            argv = argv[1:]
        if not argv:
            return
        self.command(argv, state, depth, vars_, aliases, piped, root)

    def strip_wrappers(self, argv):
        while argv:
            p = os.path.basename(argv[0])
            if p == "env":
                rest, i = argv[1:], 0
                while i < len(rest) and (rest[i].startswith("-") or re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=.*", rest[i])):
                    if rest[i] in ("-u", "--unset", "-C", "--chdir", "-S", "--split-string"):
                        if rest[i] in ("-S", "--split-string") and i + 1 < len(rest):
                            rest = rest[:i] + tokenize(rest[i + 1]) + rest[i + 2:]
                            continue
                        i += 1
                    i += 1
                if i >= len(rest):
                    return ["env"]
                argv = rest[i:]
            elif p in WRAPPERS:
                rest, i = argv[1:], 0
                while i < len(rest) and rest[i].startswith("-"):
                    if rest[i] in ("-n", "-u", "-g", "-c", "-o", "-e", "-i"):
                        i += 1
                    i += 1
                argv = rest[i:]
            elif p == "timeout":
                rest = [a for a in argv[1:]]
                while rest and rest[0].startswith("-"):
                    rest = rest[1:]
                argv = rest[1:]
            elif p == "xargs":
                rest, i = argv[1:], 0
                while i < len(rest) and rest[i].startswith("-"):
                    if rest[i] in ("-I", "-n", "-P", "-L", "-d", "-E", "-s"):
                        i += 1
                    i += 1
                argv = rest[i:]
            elif p in ("npx", "pnpx", "bunx"):
                rest = argv[1:]
                while rest and rest[0].startswith("-"):
                    rest = rest[2:] if rest[0] in ("-p", "--package") else rest[1:]
                argv = rest
            elif p in ("pnpm", "npm") and len(argv) > 1 and argv[1] in ("dlx", "exec", "x"):
                rest = argv[2:]
                while rest and rest[0].startswith("-"):
                    rest = rest[1:]
                argv = rest
            else:
                return argv
        return argv

    def command(self, argv, state, depth, vars_, aliases, piped, root):
        cwd = state["cwd"]
        argv = self.strip_wrappers(argv)
        if not argv:
            return
        if argv == ["env"]:
            raise Deny("printing the whole environment can leak secrets.")
        prog_path = argv[0]
        prog = os.path.basename(prog_path)
        args = argv[1:]
        if prog in aliases and depth < MAX_DEPTH:
            self.analyze(aliases[prog] + " " + " ".join(shlex.quote(a) for a in args), cwd, depth + 1, vars_, aliases)
            return
        if prog == "alias":
            for a in args:
                if "=" in a:
                    n, v = a.split("=", 1)
                    aliases[n] = v
                    self.analyze(v, cwd, depth + 1, vars_, aliases)
            return
        if prog == "export":
            for a in args:
                if a == "-p":
                    raise Deny("printing the whole environment can leak secrets.")
                if "=" in a:
                    k, v = a.split("=", 1)
                    vars_[k] = v
            return
        if prog == "cd":
            target = args[0] if args else os.path.expanduser("~")
            state["cwd"] = os.path.normpath(os.path.join(cwd, os.path.expanduser(target)))
            return
        if prog in ("printenv",) and not args:
            raise Deny("printing the whole environment can leak secrets.")
        if prog in ("set", "declare", "typeset") and (not args or args in (["-x"], ["-p"], ["-px"])):
            raise Deny("printing the whole environment can leak secrets.")
        # human-only commands, also when run as "bash <script> ..."
        hp, ha = prog, args
        if prog in SHELLS and "-c" not in args:
            i = next((n for n, a in enumerate(args) if not a.startswith("-")), None)
            if i is not None:
                hp, ha = os.path.basename(args[i]), args[i + 1:]
        if hp in ("eng-approve", "approve.sh"):
            raise Deny("approvals are given by the human in their own terminal (eng-approve).")
        if hp in ("eng-github", "github-setup.sh") and ("--apply" in ha or "apply" in ha[:1]):
            raise Deny("changing branch protection is a human step (eng-github --apply in your own terminal).")
        if hp in ("eng-autonomy", "autonomy.sh") and ha[:1] == ["set"]:
            raise Deny("only the human sets the autonomy level.")
        if hp == "round.sh" and "--reset" in ha:
            raise Deny("resetting the round counter is a human step.")
        if hp == "eng-incident-clear":
            raise Deny("clearing incidents is a human step.")
        # shells and code
        if prog in SHELLS:
            self.shell(args, cwd, depth, vars_, aliases, piped)
            return
        if prog == "eval":
            self.analyze(" ".join(args), cwd, depth + 1, vars_, aliases)
            return
        if prog in ("source", "."):
            if args:
                self.file(args[0], cwd, depth)
            return
        if prog in CODE_RUNNERS:
            self.code_runner(prog, args, cwd, root)
            return
        if "/" in prog_path and prog not in ("git", "gh"):
            self.file(prog_path, cwd, depth)
        # secrets
        if prog in SECRET_READERS:
            for a in args:
                if ENV_FILE.search(a) and not ENV_OK.search(a):
                    raise Deny("reading a .env file. Use the variable names, not the values.")
        # destructive deletes
        if prog == "rm" and any(re.fullmatch(r"-[A-Za-z]*r[A-Za-z]*", a) or a in ("--recursive", "-R") for a in args) \
                and any(re.fullmatch(r"-[A-Za-z]*f[A-Za-z]*", a) or a == "--force" for a in args):
            for a in args:
                if a in ("/", "/*", "~", "~/", "$HOME", "${HOME}", "$HOME/", os.path.expanduser("~")):
                    raise Deny("recursive delete of / or home.")
        # protected writes
        if prog in WRITERS or (prog in ("sed", "perl", "gsed") and any(a.startswith("-i") or a.startswith("--in-place") or a == "-pi" for a in args)):
            targets = [a for a in args if not a.startswith("-") or a.startswith("of=")]
            if prog in ("mkdir",):
                targets = []
            for a in targets:
                r = protected(a, cwd, root)
                if r:
                    raise Deny("writing %s is a human step (protected path)." % r)
        if prog == "git":
            self.git(args, cwd, root, depth)
            return
        if prog == "gh":
            self.gh(args, cwd, root, depth)
            return
        if prog in ("glab",) and "merge" in args:
            raise Deny("merging a merge request is a human step.")
        if prog == "hub" and "merge" in args:
            raise Deny("merging is a human step.")
        if prog in ("curl", "wget", "http", "https", "xh", "httpie"):
            self.http(args)
        self.deploy(prog, args)

    def shell(self, args, cwd, depth, vars_, aliases, piped):
        i = 0
        while i < len(args):
            a = args[i]
            if a.startswith("-") and not a.startswith("--") and "c" in a[1:]:
                if i + 1 < len(args):
                    self.analyze(args[i + 1], cwd, depth + 1, vars_, aliases)
                return
            if a in ("-o", "+o", "--rcfile", "--init-file"):
                i += 2
                continue
            if a.startswith("-") or a.startswith("+"):
                i += 1
                continue
            self.file(a, cwd, depth)
            return
        if piped:
            self.asks.append("piping text into a shell hides the real command from the guard")

    def file(self, path, cwd, depth):
        p = os.path.normpath(os.path.join(cwd, os.path.expanduser(path)))
        if not os.path.isfile(p) or trusted_script(p, cwd):
            return
        try:
            if os.path.getsize(p) > 256 * 1024:
                self.asks.append("script %s is too large for the guard to read" % path)
                return
        except OSError:
            return
        text = read(p) or ""
        if "\0" in text[:2048]:
            self.asks.append("%s is a binary; the guard cannot see what it runs" % path)
            return
        first = text.splitlines()[0] if text else ""
        if first.startswith("#!") and any(r in first for r in ("python", "node", "perl", "ruby", "deno", "bun")):
            self.scan_code(text, cwd, repo_root(cwd))
            return
        self.analyze(text, os.path.dirname(p), depth + 1)

    def code_runner(self, prog, args, cwd, root):
        code = None
        for i, a in enumerate(args):
            if a in ("-c", "-e", "--eval", "-E", "-p", "--print", "-r") and i + 1 < len(args):
                code = args[i + 1]
                break
        if code is None:
            for a in args:
                if not a.startswith("-"):
                    p = os.path.join(cwd, a)
                    if os.path.isfile(p) and os.path.getsize(p) < 256 * 1024 and not trusted_script(p, cwd):
                        code = read(p)
                    break
        if code:
            self.scan_code(code, cwd, root)

    def scan_code(self, code, cwd, root):
        flat = re.sub(r"[\"'`,\[\](){};+]", " ", code)
        flat = re.sub(r"\s+", " ", flat)
        if re.search(r"\bgh\s+pr\s+merge\b", flat) or re.search(r"mergePullRequest|enablePullRequestAutoMerge", code):
            raise Deny("code that merges a PR is a human step.")
        if re.search(r"\bgit\s+(-C\s+\S+\s+)?push\b[^\n]*(\bmain\b|\bmaster\b|--force\b|\s-f\b|--mirror|--all)", flat):
            raise Deny("code that pushes to main or force-pushes is blocked.")
        if re.search(r"api\.github\.com\S*/(merge|git/refs)", flat):
            raise Deny("code that calls the GitHub merge or refs API is blocked.")
        if re.search(r"eng-approve|approve\.sh|eng-approvals|autonomy\.yaml|incidents\.log|eng-incidents", code):
            raise Deny("code that touches approvals, the autonomy level or incidents is a human step.")
        if re.search(r"alias\.[A-Za-z0-9_-]+", code) and "git" in code and "config" in code:
            raise Deny("code that defines git aliases is blocked.")
        for m in re.finditer(r"[\"']([^\"'\n]{3,200})[\"']", code):
            s = m.group(1)
            if ("/" in s or s.startswith(".")) and protected(s, cwd, root) and re.search(
                    r"open|write|unlink|remove|rename|copy|replace|rmtree|truncate|chmod|writeFile|appendFile|fs\.", code):
                raise Deny("code that writes %s is blocked (protected path)." % s)
        if re.search(r"subprocess|os\.system|child_process|exec\(|spawn|system\(|Popen|`", code):
            for m in re.finditer(r"[\"']((?:gh|git|vercel|npm|terraform|kubectl)\s[^\"'\n]+)[\"']", code):
                try:
                    self.analyze(m.group(1), cwd, MAX_DEPTH - 1)
                except Deny:
                    raise

    # git ----------------------------------------------------------------
    def git(self, args, cwd, root, depth):
        i = 0
        while i < len(args) and args[i].startswith("-"):
            a = args[i]
            if a == "-C" and i + 1 < len(args):
                cwd = os.path.normpath(os.path.join(cwd, os.path.expanduser(args[i + 1])))
                root = repo_root(cwd)
                i += 2
                continue
            if a == "-c" and i + 1 < len(args):
                k = args[i + 1].split("=", 1)[0].lower()
                if k.startswith("alias."):
                    raise Deny("defining a git alias inline hides the real command.")
                if k in ("core.hookspath", "core.sshcommand") or k.startswith("hook."):
                    raise Deny("overriding %s skips the project's hooks." % k)
                i += 2
                continue
            if a.startswith("--config-env") or a.startswith("-c"):
                raise Deny("inline git config is blocked for agents.")
            if a in ("--git-dir", "--work-tree", "--namespace", "--exec-path", "--super-prefix") and "=" not in a:
                i += 2
                continue
            i += 1
        if i >= len(args):
            return
        sub, rest = args[i], args[i + 1:]
        if sub not in KNOWN_GIT:
            val = git(cwd, "config", "--get", "alias." + sub)
            if val:
                if depth >= MAX_DEPTH:
                    raise Deny("git alias chain too deep.")
                if val.startswith("!"):
                    self.analyze(val[1:] + " " + " ".join(shlex.quote(r) for r in rest), cwd, depth + 1)
                else:
                    self.git(tokenize(val) + rest, cwd, root, depth + 1)
                return
            return
        branch = current_branch(cwd)
        on_main = branch in MAIN_BRANCHES
        if sub == "push":
            self.push(rest, cwd, branch)
        elif sub == "commit":
            self.commit(rest, cwd, root, branch)
        elif sub in ("merge", "rebase", "cherry-pick", "reset", "pull") and on_main:
            targets = [r for r in rest if not r.startswith("-")]
            if sub == "pull":
                if any(":" in t for t in targets[1:]):
                    raise Deny("pulling into a different ref from main is blocked.")
                return
            ok = all(re.fullmatch(r"(origin|upstream)/(main|master)|@\{u(pstream)?\}|HEAD(~\d+|\^)?", t) for t in targets) \
                if targets else sub in ("reset",)
            if sub == "reset" and targets and all(t.startswith("HEAD") for t in targets) and "--hard" not in rest:
                ok = True
            if not ok:
                raise Deny("git %s on %s moves main locally. Work on a branch; a merge goes through a PR." % (sub, branch))
        elif sub == "config":
            setting = [r for r in rest if not r.startswith("-")]
            reading = any(r in ("--get", "--get-all", "--get-regexp", "--list", "-l", "--show-origin") for r in rest)
            if not reading and setting:
                k = setting[0].lower()
                if k.startswith("alias.") or k in ("core.hookspath",) or k.startswith("hook."):
                    raise Deny("git config %s is blocked for agents (it can hide commands or skip hooks)." % setting[0])
        elif sub == "update-ref" or sub == "symbolic-ref" and len([r for r in rest if not r.startswith("-")]) > 1:
            if any(re.search(r"(^|/)(main|master)$", r) for r in rest):
                raise Deny("moving main or master directly is blocked.")
        elif sub == "branch":
            if any(r in ("-f", "--force", "-M", "-C", "-D", "-m", "-c") for r in rest) and any(r in MAIN_BRANCHES for r in rest):
                raise Deny("rewriting the main branch is blocked.")
        elif sub in ("checkout", "switch"):
            if any(r in ("-B", "-C", "--force-create") for r in rest) and any(r in MAIN_BRANCHES for r in rest):
                raise Deny("resetting main with checkout -B is blocked.")
        elif sub == "fetch":
            for r in rest:
                if ":" in r and not r.startswith("-"):
                    src, dst = r.lstrip("+").split(":", 1)
                    if re.sub(r"^refs/heads/", "", dst) in MAIN_BRANCHES and re.sub(r"^refs/heads/", "", src) not in MAIN_BRANCHES:
                        raise Deny("fetching another ref into main is blocked.")
        if sub in ("checkout", "restore", "rm", "mv", "apply", "clean"):
            for r in rest:
                pr = protected(r, cwd, root)
                if pr and not r.startswith("-"):
                    raise Deny("changing %s is a human step (protected path)." % pr)

    def push(self, rest, cwd, branch):
        self.saw_push = True
        force = mirror = delete = False
        positional = []
        i = 0
        while i < len(rest):
            a = rest[i]
            if "$" in a or "`" in a:
                raise Deny("push with an unresolved variable. Write the branch name out.")
            if a == "--no-verify":
                raise Deny("--no-verify skips the project's checks.")
            if a in ("--force", "--force-if-includes") and a == "--force":
                force = True
            elif a.startswith("--force-with-lease") or a == "--force-if-includes":
                pass
            elif a in ("--mirror", "--all", "--prune"):
                mirror = True
            elif a in ("--delete",):
                delete = True
            elif a in ("-o", "--push-option", "--repo", "--receive-pack", "--exec"):
                i += 1
            elif re.fullmatch(r"-[A-Za-z]+", a):
                if "f" in a:
                    force = True
                if "d" in a:
                    delete = True
            elif a.startswith("-"):
                pass
            else:
                positional.append(a)
            i += 1
        if mirror:
            raise Deny("push --mirror/--all/--prune also writes main. Push one branch.")
        refs = positional[1:]
        if force or any(r.startswith("+") for r in refs):
            raise Deny("force-push without --force-with-lease.")
        if not refs:
            if branch in MAIN_BRANCHES or not branch:
                raise Deny("push from %s. Work on a branch." % (branch or "a detached HEAD"))
            return
        for r in refs:
            r = r.lstrip("+")
            src, dst = (r.split(":", 1) + [None])[:2] if ":" in r else (r, r)
            dst = re.sub(r"^refs/heads/", "", dst or "")
            src = re.sub(r"^refs/heads/", "", src or "")
            if dst in ("HEAD", "@") or (dst == "" and src in ("HEAD", "@")):
                dst = branch
            if src in ("HEAD", "@") and ":" not in r:
                dst = branch
            if dst in MAIN_BRANCHES or (delete and src in MAIN_BRANCHES):
                raise Deny("pushing to main or master. Open a PR from a branch.")

    def commit(self, rest, cwd, root, branch):
        valued = {"-m", "-F", "-c", "-C", "-t", "--author", "--date", "--message", "--file", "--template",
                  "--fixup", "--squash", "--cleanup", "--reuse-message", "--reedit-message", "--trailer", "-S"}
        i, all_flag, paths = 0, False, []
        while i < len(rest):
            a = rest[i]
            if a == "--no-verify":
                raise Deny("--no-verify skips the project's checks.")
            if a in valued:
                i += 2
                continue
            if a == "--":
                paths += rest[i + 1:]
                break
            if a in ("-a", "--all"):
                all_flag = True
            elif re.fullmatch(r"-[A-Za-z]+", a):
                letters = a[1:]
                if "n" in letters:
                    raise Deny("git commit -n skips the project's checks.")
                if "a" in letters:
                    all_flag = True
                if letters[-1] in "mFcCt":
                    i += 2
                    continue
            elif not a.startswith("-"):
                paths.append(a)
            i += 1
        if branch in MAIN_BRANCHES:
            raise Deny("committing on %s. Create a branch first." % branch)
        if not root:
            return
        files = (git(cwd, "diff", "--cached", "--name-only") or "").splitlines()
        if all_flag:
            files += (git(cwd, "diff", "--name-only") or "").splitlines()
        if paths:
            files += [rel_to_root(root, p, cwd) or p for p in paths]
        files = [f for f in dict.fromkeys(files) if f]
        for f in files:
            pr = protected(f, root, root)
            if pr and not any(rx.search(f) for rx in SCRIPT_WRITTEN):  # run logs and approvals.log: committed, never hand-edited
                raise Deny("this commit includes %s, which only the human changes." % pr)
        ok, why = gate(root, branch, files)
        if not ok:
            raise Deny(why)

    # gh -----------------------------------------------------------------
    def gh(self, args, cwd, root, depth):
        a = list(args)
        while a and a[0].startswith("-"):
            a = a[2:] if a[0] in ("-R", "--repo") else a[1:]
        if not a:
            return
        sub, rest = a[0], a[1:]
        if sub not in KNOWN_GH:
            rc, out, _ = run(["gh", "alias", "list"], cwd=cwd, timeout=8)
            if rc == 0:
                for line in out.splitlines():
                    if ":" in line:
                        name, exp = line.split(":", 1)
                        if name.strip() == sub:
                            exp = exp.strip()
                            if exp.startswith("!"):
                                self.analyze(exp[1:], cwd, depth + 1)
                            else:
                                self.gh(tokenize(exp) + rest, cwd, root, depth + 1)
                            return
            return
        if sub == "alias" and rest[:1] and rest[0] in ("set", "import"):
            raise Deny("gh aliases can hide a merge. Ask the human to add one.")
        if sub == "pr" and rest[:1] == ["merge"]:
            self.saw_merge = True
            self.notes.append(merge_policy(rest[1:], cwd, root))
            return
        if sub == "pr" and rest[:1] == ["review"] and any(r in ("--approve", "-a") for r in rest):
            raise Deny("approving a PR is a human review.")
        if sub == "api":
            joined = " ".join(rest)
            if re.search(r"/merge\b|mergePullRequest|enablePullRequestAutoMerge|/git/refs|updateRef|createRef|"
                         r"/reviews\b|addPullRequestReview|submitPullRequestReview|/branches/[^ ]+/protection", joined, re.I):
                raise Deny("gh api call that merges, moves refs, approves or changes branch protection.")
            if re.search(r"/deployments|/dispatches|/releases", joined, re.I) and re.search(r"-X\s*(POST|PUT|PATCH)|--method\s*(POST|PUT|PATCH)|-f |-F |--field|--input", joined, re.I):
                self.asks.append("gh api call that deploys or publishes")
            return
        if sub == "release" and rest[:1] and rest[0] in ("create", "upload", "edit"):
            self.asks.append("publishing a release")
        if sub == "workflow" and rest[:1] == ["run"]:
            self.asks.append("starting a workflow (it may deploy)")
        if sub == "repo" and rest[:1] and rest[0] in ("delete", "archive", "rename"):
            raise Deny("deleting, archiving or renaming a repo is a human step.")
        if sub == "ruleset" or (sub == "api" and "protection" in rest):
            pass

    def http(self, args):
        joined = " ".join(args)
        if re.search(r"api\.github\.com|/api/v3/|/api/graphql|/graphql", joined) and re.search(
                r"/merge\b|mergePullRequest|/git/refs|updateRef|/reviews\b|/protection", joined, re.I):
            raise Deny("calling the GitHub merge, refs, review or protection API directly.")
        if re.search(r"/merge_requests/\d+/merge", joined):
            raise Deny("calling the GitLab merge API directly.")

    def deploy(self, prog, args):
        a = args
        hit = None
        if prog in ("npm", "pnpm", "yarn", "bun") and "publish" in a:
            hit = "%s publish" % prog
        elif prog == "cargo" and "publish" in a or prog == "gem" and "push" in a or prog == "twine" and "upload" in a:
            hit = prog
        elif prog in ("poetry", "uv") and "publish" in a:
            hit = prog + " publish"
        elif prog == "terraform" and any(x in a for x in ("apply", "destroy")):
            hit = "terraform"
        elif prog == "pulumi" and any(x in a for x in ("up", "destroy")):
            hit = "pulumi"
        elif prog == "vercel" and any(x.startswith("--prod") for x in a):
            hit = "vercel --prod"
        elif prog == "netlify" and "deploy" in a and any(x.startswith("--prod") for x in a):
            hit = "netlify deploy --prod"
        elif prog in ("fly", "flyctl") and "deploy" in a:
            hit = "fly deploy"
        elif prog == "kubectl" and any(x in a for x in ("apply", "delete", "rollout", "replace", "patch", "scale")):
            hit = "kubectl"
        elif prog == "helm" and any(x in a for x in ("install", "upgrade", "uninstall", "rollback")):
            hit = "helm"
        elif prog == "docker" and ("push" in a[:2] or a[:2] == ["image", "push"]):
            hit = "docker push"
        elif prog in DEPLOY_CLIS and any(x in DEPLOY_WORDS for x in a):
            hit = prog
        elif prog in ("npm", "pnpm", "yarn", "bun", "make", "just", "task", "mise", "rake") and any(
                re.search(r"(deploy|release|publish|ship)", x, re.I) for x in a if not x.startswith("-")):
            hit = "%s %s" % (prog, " ".join(a)[:60])
        if hit:
            self.asks.append("deploy or publish command: %s" % hit)


# ---------------------------------------------------------------- hook protocol

def respond(event, surface, decision, msg):
    if decision == "allow":
        if surface in ("cursor-shell", "cursor-tool", "cursor-subagent"):
            print(json.dumps({"permission": "allow"}))
        sys.exit(0)
    if decision == "ask":
        if surface == "cursor-shell":
            m = "Needs human approval: " + msg
            print(json.dumps({"permission": "ask", "user_message": m, "agent_message": m}))
            sys.exit(0)
        if surface == "claude":
            print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "ask",
                                                     "permissionDecisionReason": "Needs human approval: " + msg}}))
            sys.exit(0)
        msg = msg + " (no approval prompt on this surface)"
    m = "Blocked by engineering-team guard: " + msg
    if surface in ("cursor-shell", "cursor-tool", "cursor-subagent"):
        print(json.dumps({"permission": "deny", "user_message": m,
                          "agent_message": m + " Stop and hand this step to the human."}))
    print(m + " Stop and hand this step to the human.", file=sys.stderr)
    sys.exit(2)


def check_command(cmd, cwd, event="cli"):
    an = Analyzer(cwd, event)
    an.analyze(cmd, cwd)
    flat = " " + re.sub(r"[\"'`;&|(){}$\\]", " ", cmd) + " "
    if not an.saw_merge and re.search(r"\sgh\s+(-R\s+\S+\s+)?pr\s+merge\s", flat):
        raise Deny("a PR merge is hidden in this command where the guard cannot check it.")
    if not an.saw_push and re.search(r"\sgit\s+(\S+\s+)*?push\s+\S+\s+(\S*:)?(refs/heads/)?(main|master)\s", flat):
        raise Deny("a push to main is hidden in this command.")
    if OLD_DEPLOY_RE.search(cmd) and not an.asks:
        an.asks.append("deploy or publish command: %s" % cmd[:120])
    return an


def hook():
    raw = sys.stdin.read()
    try:
        d = json.loads(raw) if raw.strip() else {}
    except ValueError:
        respond("", "claude", "deny", "unreadable hook input.")
    event = d.get("hook_event_name") or d.get("hookEventName") or ""
    tool = d.get("tool_name") or d.get("toolName") or ""
    ti = d.get("tool_input") or d.get("toolInput") or {}
    if not isinstance(ti, dict):
        ti = {}
    cmd = d.get("command") or ti.get("command") or ""
    cwd = d.get("cwd") or ti.get("working_directory") or d.get("workspaceRoot") or ""
    if not cwd or not os.path.isdir(cwd):
        roots = d.get("workspace_roots") or []
        cwd = roots[0] if roots and os.path.isdir(roots[0]) else (
            os.environ.get("CURSOR_PROJECT_DIR") or os.environ.get("CLAUDE_PROJECT_DIR") or os.getcwd())
    if event == "beforeShellExecution":
        surface = "cursor-shell"
    elif event in ("preToolUse",):
        surface = "cursor-tool"
    elif event == "subagentStart":
        surface = "cursor-subagent"
    elif "tool_input" in d or "tool_name" in d:
        surface = "claude"
    else:
        surface = "tui" if event else "cursor-shell"
    try:
        if event == "subagentStart":
            name = ("%s %s" % (d.get("subagent_type", ""), d.get("task", ""))).lower()
            br = d.get("git_branch") or ""
            root = repo_root(cwd)
            if root and br and re.search(r"eng-(builder|verifier|release-ops)", name):
                ok, why = gate(root, br)
                if not ok:
                    respond(event, surface, "deny", why)
            respond(event, surface, "allow", "")
        if cmd:
            an = check_command(cmd, cwd, event)
            if an.asks:
                respond(event, surface, "ask", "; ".join(dict.fromkeys(an.asks)))
            respond(event, surface, "allow", "")
        path = (ti.get("file_path") or ti.get("path") or ti.get("target_file") or ti.get("filePath")
                or ti.get("notebook_path") or d.get("file_path") or "")
        readers = {"read", "grep", "glob", "ls", "read_file", "list_dir", "search", "codebase_search", "webfetch",
                   "websearch", "task", "todowrite"}
        if path and tool.lower() not in readers:
            root = repo_root(cwd if os.path.isdir(cwd) else os.path.dirname(path))
            r = protected(path, cwd, root)
            if r:
                respond(event, surface, "deny", "editing %s is a human step (protected path)." % r)
        respond(event, surface, "allow", "")
    except Deny as e:
        respond(event, surface, "deny", str(e))
    except SystemExit:
        raise
    except Exception as e:  # fail closed
        respond(event, surface, "deny", "guard error (%s: %s); failing closed." % (type(e).__name__, e))


def main():
    if len(sys.argv) == 1:
        hook()
        return
    mode = sys.argv[1]
    if mode == "level":
        root = repo_root(sys.argv[2] if len(sys.argv) > 2 else ".") or "."
        lv, info = effective_level(root)
        print("effective: L%d" % lv)
        print("configured: %s (on %s, since %s)" % (info["configured"], info["base"] or "none", info["since"] or "-"))
        for r in info["reasons"]:
            print("note: " + r)
        for n in (1, 2, 3):
            if "L%d" % n in info:
                print("L%d limits: %d lines, %d files" % (n, info["L%d" % n]["max_lines"], info["L%d" % n]["max_files"]))
        return
    if mode == "gate":
        root = repo_root(sys.argv[2] if len(sys.argv) > 2 else ".")
        if not root:
            print("not a git repository")
            sys.exit(1)
        br = sys.argv[3] if len(sys.argv) > 3 else current_branch(root)
        ok, why = gate(root, br)
        print(("OPEN  " if ok else "CLOSED  ") + why)
        sys.exit(0 if ok else 1)
    if mode == "approval":
        root = repo_root(sys.argv[2] if len(sys.argv) > 2 else ".")
        kind = sys.argv[3] if len(sys.argv) > 3 else ""
        if not root or kind not in ("intent", "spec"):
            print("usage: guard.py approval <repo> intent|spec [slug]")
            sys.exit(64)
        slug = sys.argv[4] if len(sys.argv) > 4 else ""
        if yaml_value(project_yaml(root), "phase", "active") != "greenfield" and not slug:
            print("usage: guard.py approval <repo> intent|spec <slug> (slug needed outside greenfield)")
            sys.exit(64)
        key, intent, spec = task_artifacts(root, slug or "project")
        ok, why = approval_ok(root, key, kind, intent if kind == "intent" else spec)
        print(("APPROVED  " if ok else "NOT APPROVED  ") + why)
        sys.exit(0 if ok else 1)
    if mode == "chat-allowed":
        root = repo_root(sys.argv[2] if len(sys.argv) > 2 else ".")
        ok, why = chat_allowed(root) if root else (False, "not a git repository")
        print(("ON  " if ok else "OFF  ") + why)
        sys.exit(0 if ok else 1)
    if mode == "check-command":
        cwd, cmd = sys.argv[2], sys.argv[3]
        try:
            an = check_command(cmd, cwd)
            print("ask: " + "; ".join(an.asks) if an.asks else "allow")
            sys.exit(0)
        except Deny as e:
            print("deny: " + str(e))
            sys.exit(2)
    print(__doc__)
    sys.exit(64)


if __name__ == "__main__":
    main()
