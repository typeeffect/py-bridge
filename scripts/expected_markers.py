#!/usr/bin/env python3

import re

ERROR_MARKER_RE = re.compile(r'#\s*E(?:\[([^\]]+)\])?(?=\s|$|\?|:)')


def expected_error_marker_match(line):
    stripped = line.lstrip()
    if stripped.startswith("#"):
        return None
    return ERROR_MARKER_RE.search(line)


def has_expected_error_marker(line):
    return expected_error_marker_match(line) is not None


def parse_expected_markers(lines):
    groups = {}
    group_order = []
    expected_lines = set()

    for i, line in enumerate(lines, 1):
        match = expected_error_marker_match(line)
        if match is None:
            continue
        label = match.group(1)
        key = f"label:{label}" if label else f"line:{i}"
        if key not in groups:
            groups[key] = {
                "key": key,
                "label": label,
                "lines": [],
                "texts": [],
            }
            group_order.append(key)
        groups[key]["lines"].append(i)
        groups[key]["texts"].append(line.rstrip())
        expected_lines.add(i)

    ordered_groups = [groups[key] for key in group_order]
    return {
        "groups": ordered_groups,
        "expected_lines": expected_lines,
    }
