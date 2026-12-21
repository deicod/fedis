"""Print one Fedis assignment from the Markdown plan. No external dependencies."""

import argparse
import re
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent
ID = r"M[1-9][0-9]*-[0-9]{2}[a-z]?"


@dataclass
class Task:
    page: Path
    intro: str
    body: str
    needs: list[str]
    done: bool
    result: str


def load_tasks():
    tasks = {}
    pages = sorted(ROOT.glob("m[0-9]*.md"), key=lambda p: int(p.stem[1:]))
    for page in pages:
        intro, *sections = page.read_text(encoding="utf-8").split("\n## ")
        if not sections:
            raise ValueError(f"{page.name} has no tasks")
        for section in sections:
            name, _, body = section.strip().partition("\n")
            body = body.strip()
            if not re.fullmatch(ID, name) or not name.startswith(
                page.stem.upper() + "-"
            ):
                raise ValueError(f"{page.name} has invalid task ID {name}")
            if name in tasks:
                raise ValueError(f"Duplicate task {name}")
            title = re.match(r"- \[([ xX])\] \*\*(.+?)\*\*\n", body)
            if not title or "Read [" not in body or "\n**Verify** " not in body:
                raise ValueError(f"{name} needs a checkbox, reading and verification")
            requires = re.search(r"^Requires (.+?)\. Read ", body, re.MULTILINE)
            needs = []
            if requires:
                for ref in requires[1].split(", "):
                    dep = ref.split("]")[0].removeprefix("[")
                    if dep not in tasks:
                        raise ValueError(f"{name} needs missing or later task {dep}")
                    target = "" if tasks[dep].page == page else tasks[dep].page.name
                    if ref != f"[{dep}]({target}#{dep.lower()})":
                        raise ValueError(f"{name} has a broken link to {dep}")
                    needs.append(dep)
            elif "\nRequires " in body:
                raise ValueError(f"{name} has malformed prerequisites")
            done = title[1].lower() == "x"
            note = re.search(
                r"^\*\*Result\.\*\* (.+?)(?:\n\n|\Z)", body, re.MULTILINE | re.DOTALL
            )
            if done and (not note or any(not tasks[d].done for d in needs)):
                raise ValueError(f"{name} needs a result and completed prerequisites")
            tasks[name] = Task(
                page, intro.strip(), body, needs, done, note[1] if note else ""
            )
    if not tasks:
        raise ValueError("No task pages found")
    return tasks


def brief(tasks, name):
    task = tasks[name]
    guide = (ROOT / "README.md").read_text(encoding="utf-8")
    rules = guide.split("\n## Session instructions\n", 1)[1].split("\n## ", 1)[0]
    parts = [
        f"Work only on {name} in docs/tasks/{task.page.name}.",
        rules.strip(),
        task.intro,
        f"## {name}\n\n{task.body}",
    ]
    if task.done:
        parts[0] = (
            f"{name} is checked in docs/tasks/{task.page.name}. "
            "If its PR is still open, resume the review loop on that PR. "
            "If merged into main, review only."
        )
    missing = [d for d in task.needs if not tasks[d].done]
    if missing:
        parts[0] = (
            f"Preview of {name} in docs/tasks/{task.page.name}. "
            f"Complete {', '.join(missing)} before starting this task."
        )
    for dep in task.needs:
        if tasks[dep].done:
            parts.append(f"### {dep} result\n\n{tasks[dep].result}")
    return "\n\n".join(parts)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("task", nargs="?", help="Task ID, e.g. M1-01")
    parser.add_argument(
        "--check", action="store_true", help="Validate the plan and exit"
    )
    args = parser.parse_args()
    try:
        tasks = load_tasks()
    except ValueError as error:
        parser.error(str(error))
    if args.check:
        print(f"{len(tasks)} tasks, {sum(t.done for t in tasks.values())} checked")
        return
    name = args.task or next(
        (
            n
            for n, t in tasks.items()
            if not t.done and all(tasks[d].done for d in t.needs)
        ),
        None,
    )
    if name is None:
        print("All tasks are complete.")
    elif name.capitalize() not in tasks:
        parser.error(f"Unknown task {name}")
    else:
        print(brief(tasks, name.capitalize()))


if __name__ == "__main__":
    main()
