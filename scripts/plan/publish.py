#!/usr/bin/env python3
"""Publish the Clipra Desktop plan (scripts/plan/issues.json) as GitHub issues and a project.

Run from the repository root with `gh` logged in (the token needs the `project` scope):

    python3 scripts/plan/plan.py        # regenerate issues.json and the roadmap first
    python3 scripts/plan/publish.py --dry-run   # render the issue bodies to scripts/plan/.bodies
    python3 scripts/plan/publish.py     # create labels, milestones, issues, sub-issues and the project

It is safe to run again: issues are matched by title and reused, missing pieces are added.
A log is written to scripts/plan/.publish-log.json.
"""
import json, os, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
PLAN = os.path.join(ROOT, 'scripts', 'plan', 'issues.json')
LOG = os.path.join(ROOT, 'scripts', 'plan', '.publish-log.json')
BODIES = os.path.join(ROOT, 'scripts', 'plan', '.bodies')

log = {'steps': [], 'errors': [], 'issues': {}}


def save_log():
    with open(LOG, 'w') as f:
        json.dump(log, f, indent=1, ensure_ascii=False)


def step(msg):
    print('==> ' + msg, flush=True)
    log['steps'].append(msg)
    save_log()


def run(args, check=True, retries=2):
    for attempt in range(retries + 1):
        p = subprocess.run(args, cwd=ROOT, capture_output=True, text=True)
        if p.returncode == 0:
            return p.stdout.strip()
        err = (p.stderr or p.stdout).strip()
        if attempt < retries and any(s in err.lower() for s in ('rate limit', 'secondary', '502', '503')):
            time.sleep(30 * (attempt + 1))
            continue
        if check:
            log['errors'].append({'cmd': ' '.join(args[:6]), 'error': err[-800:]})
            save_log()
            raise SystemExit(f'Command failed: {" ".join(args[:6])}\n{err}')
        print('    warning: ' + err[-300:], flush=True)
        return None


def gh_json(args):
    out = run(['gh'] + args)
    return json.loads(out) if out else None


def render(issue, data, nums):
    def ref(k):
        return f'#{nums[k]}' if k in nums else f'`{k}`'
    titles = {i['key']: i['title'] for i in data['issues']}
    ms = next(m for m in data['milestones'] if m['id'] == issue['milestone'])
    lines = []
    if issue['kind'] == 'epic':
        lines += [f'> Epic for milestone **{ms["title"]}**', '', '## What we want to achieve', issue['goal'],
                  '', '## Tasks'] + [f'- [ ] {ref(k)} {titles[k]}' for k in issue['tasks']]
    else:
        lines += [f'> Part of {ref(issue["epic"])} · {ms["title"]}', '', '## Goal', issue['goal'],
                  '', '## Acceptance criteria'] + [f'- [ ] {a}' for a in issue['acceptance']]
        if issue['depends']:
            lines += ['', '## Depends on'] + [f'- {ref(d)} {titles[d]}' for d in issue['depends']]
    lines += ['', 'Read `docs/product/spec.md`, `docs/architecture.md` and the ADRs in `docs/adr/` first.',
              '', f'<sub>Plan key `{issue["key"]}` · generated from `scripts/plan/plan.py`</sub>']
    return '\n'.join(lines)


def main():
    data = json.load(open(PLAN))
    repo = data['repo']
    os.makedirs(BODIES, exist_ok=True)
    if '--dry-run' in sys.argv:
        fake = {i['key']: n + 1 for n, i in enumerate(data['issues'])}
        for i in data['issues']:
            open(os.path.join(BODIES, i['key'] + '.md'), 'w').write(render(i, data, fake))
        print(f'rendered {len(data["issues"])} bodies to {BODIES}')
        return

    step('labels')
    for lb in data['labels']:
        run(['gh', 'label', 'create', lb['name'], '--repo', repo, '--color', lb['color'],
             '--description', lb['description'], '--force'], check=False)

    step('milestones')
    existing_ms = {m['title'] for m in gh_json(['api', f'repos/{repo}/milestones?state=all&per_page=100'])}
    for m in data['milestones']:
        if m['title'] not in existing_ms:
            run(['gh', 'api', '-X', 'POST', f'repos/{repo}/milestones', '-f', f'title={m["title"]}',
                 '-f', f'description={m["description"]}'])
    ms_title = {m['id']: m['title'] for m in data['milestones']}

    step('issues')
    existing = {i['title']: i for i in gh_json(['issue', 'list', '--repo', repo, '--state', 'all',
                                                '--limit', '1000', '--json', 'number,title,url'])}
    nums, urls = {}, {}
    for i in data['issues']:
        if i['title'] in existing:
            nums[i['key']], urls[i['key']] = existing[i['title']]['number'], existing[i['title']]['url']
    for i in data['issues']:
        if i['key'] in nums:
            continue
        path = os.path.join(BODIES, i['key'] + '.md')
        open(path, 'w').write(render(i, data, nums))
        args = ['gh', 'issue', 'create', '--repo', repo, '--title', i['title'], '--body-file', path,
                '--milestone', ms_title[i['milestone']]]
        for lb in i['labels']:
            args += ['--label', lb]
        url = run(args, retries=3)
        nums[i['key']], urls[i['key']] = int(url.rstrip('/').split('/')[-1]), url
        log['issues'][i['key']] = {'number': nums[i['key']], 'url': url}
        save_log()
        print(f'    #{nums[i["key"]]} {i["title"]}', flush=True)
        time.sleep(1.5)

    step('cross references')
    for i in data['issues']:
        path = os.path.join(BODIES, i['key'] + '.md')
        open(path, 'w').write(render(i, data, nums))
        run(['gh', 'issue', 'edit', str(nums[i['key']]), '--repo', repo, '--body-file', path], retries=3)
        time.sleep(1.0)

    step('sub-issues')
    for i in data['issues']:
        if i['kind'] == 'epic':
            continue
        cid = run(['gh', 'api', f'repos/{repo}/issues/{nums[i["key"]]}', '--jq', '.id'])
        run(['gh', 'api', '-X', 'POST', f'repos/{repo}/issues/{nums[i["epic"]]}/sub_issues',
             '-F', f'sub_issue_id={cid}'], check=False)
        time.sleep(0.5)

    owner, title = data['project']['owner'], data['project']['title']
    step(f'project {owner}/{title}')
    projects = gh_json(['project', 'list', '--owner', owner, '--format', 'json', '--limit', '100'])
    number = next((p['number'] for p in projects['projects'] if p['title'] == title), None)
    if number is None:
        number = gh_json(['project', 'create', '--owner', owner, '--title', title, '--format', 'json'])['number']
    for i in data['issues']:
        run(['gh', 'project', 'item-add', str(number), '--owner', owner, '--url', urls[i['key']]], check=False)
        time.sleep(0.5)
    step(f'done: {len(nums)} issues in project {number}')


if __name__ == '__main__':
    try:
        main()
    finally:
        save_log()
