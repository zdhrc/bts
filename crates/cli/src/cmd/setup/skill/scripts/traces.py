#!/usr/bin/env python3
"""Read a bts dry run without drowning in it.

  bts write traces --from shape.bt --count 24 --over 8h --seed 42 --dry-run > dry.json
  python3 traces.py dry.json              one line per trace: spans, length, root output and metadata
  python3 traces.py dry.json --count KEY  how often each value of a root field occurs, e.g. metadata.resolution
  python3 traces.py dry.json --trace 3    trace 3 as a span tree with times, inputs and outputs
  python3 traces.py dry.json --trace 3 --full   the same without shortening values
  python3 traces.py dry.json --repeats    text that appears word for word in more than one trace

The same views read an experiment preview, one trace per case:
  bts write experiments --from shape.bt --dry-run --local > preview.json
"""
import collections, json, sys

def short(v, k):
    s = v if isinstance(v, str) else json.dumps(v, ensure_ascii=False)
    return s if k is None or len(s) <= k else s[:k] + " ...(+%d)" % (len(s) - k)

def dig(obj, path):
    for key in path.split("."):
        obj = obj.get(key) if isinstance(obj, dict) else None
    return obj

def main():
    args = sys.argv[1:]
    if not args or args[0] in ("-h", "--help"):
        print(__doc__); return
    text = open(args[0]).read()
    if not text.strip():
        sys.exit("%s is empty, so the bts command failed. Run it again without the redirect to read its error." % args[0])
    data = json.loads(text)
    events = data.get("events")
    if events is None:
        events = [e for x in data.get("experiments", []) for r in x["results"] for e in r["events"]]
    traces = collections.OrderedDict()
    for e in events:
        traces.setdefault(e["root_span_id"], []).append(e)
    trees = []
    for evs in traces.values():
        ids = {e["span_id"] for e in evs}
        kids, root = collections.defaultdict(list), None
        for e in sorted(evs, key=lambda e: e["metrics"].get("start", 0)):
            parent = (e.get("span_parents") or [None])[0]
            if parent in ids: kids[parent].append(e)
            else: root = e
        trees.append((root, kids, evs))
    limit = None if "--full" in args else 600
    if "--trace" in args:
        root, kids, evs = trees[int(args[args.index("--trace") + 1]) - 1]
        t0 = root["metrics"]["start"]
        def show(e, depth):
            m, pad = e["metrics"], "  " * depth
            a = e["span_attributes"]
            line = "%s- [%s] %s  +%.1fs for %.1fs" % (pad, a.get("type"), a.get("name"), m["start"] - t0, m["end"] - m["start"])
            if e.get("error"): line += "  ERROR " + short(e["error"], 200)
            print(line)
            print("%s    in:  %s" % (pad, short(e.get("input"), limit)))
            print("%s    out: %s" % (pad, short(e.get("output"), limit)))
            extra = {k: e[k] for k in ("metadata", "tags", "scores", "expected") if e.get(k)}
            if extra: print("%s    etc: %s" % (pad, short(extra, limit)))
            for c in kids[e["span_id"]]: show(c, depth + 1)
        show(root, 0)
    elif "--count" in args:
        key = args[args.index("--count") + 1]
        tally = collections.Counter(short(dig(root, key), 80) for root, _, _ in trees)
        for value, n in tally.most_common():
            print("%4d  %5.1f%%  %s" % (n, 100.0 * n / len(trees), value))
    elif "--repeats" in args:
        seen = collections.defaultdict(set)
        def strings(v):
            if isinstance(v, str):
                if len(v) >= 40: yield v
            elif isinstance(v, dict):
                for x in v.values(): yield from strings(x)
            elif isinstance(v, list):
                for x in v: yield from strings(x)
        for i, (root, _, evs) in enumerate(trees):
            for e in evs:
                if e["span_attributes"].get("type") == "llm":
                    inp = e.get("input")
                    msgs = [m for m in inp if isinstance(m, dict) and m.get("role") != "system"] if isinstance(inp, list) else inp
                    for s in strings([msgs, e.get("output")]): seen[s].add(i)
                else:
                    for s in strings(e.get("output")): seen[s].add(i)
        rows = sorted(((len(v), s) for s, v in seen.items() if len(v) > 1), reverse=True)[:25]
        for n, s in rows: print("in %d of %d traces: %s" % (n, len(trees), short(s, 160)))
        if not rows: print("no text of 40 characters or more repeats across traces")
    else:
        for i, (root, kids, evs) in enumerate(trees, 1):
            m = root["metrics"]
            errs = sum(1 for e in evs if e.get("error"))
            print("%3d  %2d spans  %7.1fs  %s  out: %s  meta: %s" % (i, len(evs), m["end"] - m["start"], "%d err" % errs if errs else "     ", short(root.get("output"), 110), short(root.get("metadata"), 200)))

main()
