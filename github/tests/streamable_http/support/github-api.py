#!/usr/bin/env python3
"""Writes github-api.txt from GitHub's own description of its REST API:

  gh api -H 'Accept: application/vnd.github.raw' repos/github/rest-api-description/contents/\\
descriptions/api.github.com/api.github.com.json | ./github-api.py > github-api.txt

A line for each call that the server might make: its method, its path with `{}` for
each placeholder, and the names it takes in the query and the body, those it must have
with a `!`.
"""
import json
import re
import sys

KEEP = re.compile(
    r"/user$|/search/|/repos/\{\}/\{\}($|/(actions/(artifacts|cache|caches|jobs|runs|workflows)|"
    r"branches|check-runs|code-scanning/alerts|commits|compare|contents|git|issues|labels|pulls|"
    r"releases|rules|security-advisories|tags)(/|$))")


def resolve(spec, node):
    while "$ref" in node:
        ref = node["$ref"].split("/")[1:]
        node = spec
        for key in ref:
            node = node[key]
    return node


def names(schema, spec):
    """The schema's properties, and those that are required in each of its variants."""
    schema = resolve(spec, schema)
    props, required = set(schema.get("properties", {})), set(schema.get("required", []))
    for kind in ("oneOf", "anyOf", "allOf"):
        variants = [names(s, spec) for s in schema.get(kind, [])]
        if variants:
            props |= set().union(*(p for p, _ in variants))
            pick = set.union if kind == "allOf" else set.intersection
            required |= pick(*(r for _, r in variants))
    return props, required


def show(props, required):
    return ",".join(p + "!" * (p in required) for p in sorted(props)) or "-"


def main():
    spec = json.load(sys.stdin)
    print("# By github-api.py. METHOD PATH QUERY BODY")
    for path, calls in sorted(spec["paths"].items()):
        path = re.sub(r"\{[^}]*\}", "{}", path)
        if not KEEP.match(path):
            continue
        for method, call in sorted(calls.items()):
            params = [resolve(spec, p) for p in call.get("parameters", [])]
            query = {p["name"] for p in params if p["in"] == "query"}
            must = {p["name"] for p in params if p["in"] == "query" and p.get("required")}
            content = resolve(spec, call.get("requestBody", {})).get("content", {})
            body = names(content.get("application/json", {}).get("schema", {}), spec)
            print(method.upper(), path, show(query, must), show(*body))


main()
