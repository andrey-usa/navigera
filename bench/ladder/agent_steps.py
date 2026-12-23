"""The two times the agent-tools table gives each tool, from its steps.

Tools start their browser in different calls: navigera in `start`,
agent-browser, playwright-cli and the MCP servers inside the first
navigation. So a mean over "every call but start" charges the browser's
start to some tools and not to others. Both times here are cut at the same
point for every tool: the listing page is open.
"""

# Up to the listing page being open: the tool's and the browser's start.
FIRST_PAGE_OPS = ("start", "list pages", "goto")
# Outside the canonical session (cli_agent.EXTRA_OPS): reported on their own.
EXTRA_OPS = ("snapshot b", "start warm", "quit warm")
END_OPS = ("close", "exit")


def first_page_ms(steps):
    """From nothing running to the listing page open, or None for a tool
    whose navigation shares a call with other steps (`batch`)."""
    ms = {s["op"]: s["ms"] for s in steps or []}
    return sum(ms.get(op, 0) for op in FIRST_PAGE_OPS) if "goto" in ms else None


def step_ms(steps):
    """Mean time of the session's steps once that page is open: the same
    eleven for every tool. None when a call holds several of them."""
    if first_page_ms(steps) is None:
        return None
    rest = [s["ms"] for s in steps if s["op"] not in FIRST_PAGE_OPS + EXTRA_OPS + END_OPS]
    return sum(rest) / len(rest) if rest else None
