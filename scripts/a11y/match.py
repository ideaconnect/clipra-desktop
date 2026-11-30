"""Pairs each focus of a walk (tab.py) with what Orca said after it (its debug log).

    match.py <walk file> <orca debug log>

Prints one line per key: OK and the speech, or MUTE when Orca said nothing; exits 1 if any key
went unspoken (a disabled control is skipped by Tab, so every key should speak).
"""
import re
import sys


def main():
    walk, log = sys.argv[1], sys.argv[2]
    focus, end = [], None
    for line in open(walk):
        if line.startswith('FOCUS '):
            stamp, role, name = line[6:].rstrip('\n').split('\t')
            focus.append((stamp, role, name))
        elif line.startswith('END '):
            end = line[4:].strip()
    speech = []
    for line in open(log, errors='replace'):
        m = re.match(r"(\d\d:\d\d:\d\d\.\d+) - SPEECH OUTPUT: '(.*?)(?:'(\{.*)?)?$", line)
        if m:
            speech.append((m.group(1), m.group(2)))
    silent = 0
    for i, (stamp, role, name) in enumerate(focus):
        until = focus[i + 1][0] if i + 1 < len(focus) else (end or '99')
        said = [s for t, s in speech if stamp <= t < until]
        silent += not said
        print(f"{'OK  ' if said else 'MUTE'} [{role}] {name!r} -> {' | '.join(said)[:200]}")
    print(f'{len(focus)} keys, {silent} with no speech')
    sys.exit(1 if silent or not focus else 0)


main()
