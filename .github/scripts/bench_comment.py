#!/usr/bin/env python3
"""Creates or updates the comment of the benchmark workflow on a pull request.

The comment to update is the oldest one whose first line is the first line of the body file, an
HTML comment such as `<!-- atlas-bench -->`, among the comments of the account that posts them
(`--author`, github-actions[bot] for the token of a workflow run): a marker in anybody else's
comment does not count. Without one, a comment is created.

A token that may not write to the pull request, which is what a pull request from a fork gets, is
not an error: the script warns in the log and exits with 0, as the workflow has the report in the
job summary as well.

With --dry-run, the comments come from JSON files, one per page of the list endpoint, and the
request is printed instead of sent. Python 3 standard library only.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

DEFAULT_AUTHOR = "github-actions[bot]"


def first_line(text: str) -> str:
    return text.split("\n", 1)[0].strip()


def marker_of(body: str) -> str:
    marker = first_line(body)
    if not (marker.startswith("<!--") and marker.endswith("-->")):
        raise ValueError("the body does not start with an HTML comment to find the comment by")
    return marker


def is_ours(comment: dict, marker: str, author: str) -> bool:
    login = (comment.get("user") or {}).get("login")
    return login == author and first_line(comment.get("body") or "") == marker


def find_comment(pages, marker: str, author: str) -> dict | None:
    """The first of our comments in pages of comments, oldest first; reads no page after it"""
    for page in pages:
        for comment in page:
            if is_ours(comment, marker, author):
                return comment
    return None


def plan(repo: str, number: int, existing: dict | None, body: str):
    """The method, path and payload of the request that leaves the body in the comment"""
    if existing is None:
        return "POST", f"/repos/{repo}/issues/{number}/comments", {"body": body}
    return "PATCH", f"/repos/{repo}/issues/comments/{existing['id']}", {"body": body}


def next_page(link: str | None) -> str | None:
    """The URL of the next page in a Link header, if any"""
    for url, rel in re.findall(r'<([^>]+)>\s*;\s*rel="([^"]+)"', link or ""):
        if "next" in rel.split():
            return url
    return None


class GitHub:
    def __init__(self, api_url: str, token: str):
        self.api_url = api_url.rstrip("/")
        self.token = token

    def request(self, method: str, url: str, payload: dict | None = None):
        if url.startswith("/"):
            url = self.api_url + url
        if not url.startswith(self.api_url + "/"):
            raise ValueError(f"refusing to send the token to {url}")

        request = urllib.request.Request(
            url,
            method=method,
            data=None if payload is None else json.dumps(payload).encode(),
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {self.token}",
                "Content-Type": "application/json",
                "User-Agent": "atlas-bench-comment",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response), response.headers.get("Link")

    def pages(self, path: str):
        url: str | None = path
        while url:
            page, link = self.request("GET", url)
            yield page
            url = next_page(link)


def counted(pages, counter: list[int]):
    for page in pages:
        counter[0] += 1
        yield page


def error_message(error: urllib.error.HTTPError) -> str:
    try:
        return json.load(error).get("message") or error.reason
    except (ValueError, AttributeError, OSError):
        return str(error.reason)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Create or update the benchmark comment on a pull request."
    )
    parser.add_argument(
        "--repo", default=os.environ.get("GITHUB_REPOSITORY"), help="default: $GITHUB_REPOSITORY"
    )
    parser.add_argument("--pr", required=True, type=int, help="number of the pull request")
    parser.add_argument(
        "--body-file", required=True, type=Path, help="Markdown, first line the marker"
    )
    parser.add_argument(
        "--author",
        default=DEFAULT_AUTHOR,
        help="login of the account the token posts as (default: %(default)s)",
    )
    parser.add_argument(
        "--dry-run",
        nargs="*",
        type=Path,
        metavar="PAGE",
        help="read the comments from these JSON files, one page each, and print the request "
        "instead of sending it",
    )
    args = parser.parse_args(argv)
    if not args.repo:
        parser.error("--repo is required outside GitHub Actions")

    body = args.body_file.read_text(encoding="utf-8")
    marker = marker_of(body)
    pages_read = [0]

    if args.dry_run is not None:
        pages = (json.loads(path.read_text(encoding="utf-8")) for path in args.dry_run)
        existing = find_comment(counted(pages, pages_read), marker, args.author)
        method, path, payload = plan(args.repo, args.pr, existing, body)
        print(
            json.dumps(
                {
                    "pages_read": pages_read[0],
                    "method": method,
                    "path": path,
                    "body_length": len(payload["body"]),
                }
            )
        )
        return 0

    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token:
        parser.error("GITHUB_TOKEN or GH_TOKEN must hold a token")
    github = GitHub(os.environ.get("GITHUB_API_URL", "https://api.github.com"), token)

    try:
        comments = github.pages(f"/repos/{args.repo}/issues/{args.pr}/comments?per_page=100")
        existing = find_comment(counted(comments, pages_read), marker, args.author)
        method, path, payload = plan(args.repo, args.pr, existing, body)
        comment, _ = github.request(method, path, payload)
    except urllib.error.HTTPError as error:
        message = f"HTTP {error.code} from {error.filename}: {error_message(error)}"
        if error.code == 403:
            print(
                f"::warning::Could not comment on the pull request ({message}). The token of "
                "this run may not write to it, which is the case for pull requests from forks. "
                "The results are in the job summary."
            )
            return 0
        print(f"::error::Could not comment on the pull request ({message})")
        return 1

    action = "Updated" if existing else "Created"
    print(f"{action} {comment.get('html_url')} (read {pages_read[0]} page(s) of comments)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
