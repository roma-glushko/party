# Party

## Principles

- Simple and minimal code
- Strive for high cohesion and low coupling
- Write idiomatic Rust code and project structure
- Red-green test-driven development
- Code should communicate your intent
- Code should be composable and testable
- Errors should not be ignored. Bubble them up with more context, log or handle. If it doesn't make sense to handle an error, you must leave an concise explanation why.

## CI/CD

- Github Actions must be used for CI/CD
- Use Makefile commands in Github Action pipelines to keep pipeline logic lean and be able to reproduce the same commands locally

## Changelog

- Record notable user-facing changes in the next release's notes, committed with the change:
  `go run github.com/miniscruff/changie@v1.26.0 new --kind <Added|Changed|Deprecated|Removed|Fixed|Security> --body "<description>"`.
  See RELEASE.md for the release process.
- **Notable changes only:** Document meaningful features, behavior changes, bug fixes, security fixes, and compatibility changes. Not every commit or PR needs an entry.
- **User perspective:** Explain what users can now do, what behaves differently, or what problem was fixed. Describe observable behavior, not implementation details.
- **Be specific:** Name the affected feature, UI location, or command. Describe the actual change rather than claiming something was "improved", "enhanced", or "streamlined".
- **Before and after:** When behavior changes, make the difference from the previous release clear. For removed or relocated functionality, explain where it went or what replaces it.
- **Atomic entries:** Each entry should describe one independently understandable change. Group closely related details only when they form a single user-facing behavior. Split unrelated behaviors, even when implemented in the same feature or PR.
- **Clear writing:** Use short, direct sentences in plain English. Prefer one or two sentences per entry, but don't sacrifice clarity to meet a length limit. Avoid semicolon chains, compressed lists of features, jargon, and marketing language.
- **Actionable details:** Include relevant UI paths, commands, shortcuts, defaults, or required user actions when they help explain the change.
- **Breaking changes:** Explicitly describe incompatible changes, their impact, and required migration steps.
- **Avoid noise:** Exclude internal refactoring, dependency updates, tests, and maintenance work unless they have meaningful user-facing implications.
- **Keep it accurate:** Document completed changes, not planned functionality. Avoid duplicate, speculative, or outdated entries.

Before recording an entry, ask: **Can someone who hasn't seen the code or PR understand exactly what changed and how it affects them?** If not, rewrite or split it.

## Pull Requests

- Title: Use a short, specific, imperative title describing the change (e.g., Fix session restoration after restart).
- Why: Explain the problem being solved or the motivation for the change.
- What: Summarize the meaningful changes and their observable effects, not the implementation details.
- Keep it concise: Prefer a short paragraph or a few bullets. Avoid unnecessary background, repetition, and lengthy explanations.
- Focus on intent: Explain significant design decisions or trade-offs when they aren't obvious from the diff. 
- Testing: Briefly state what was verified. Never claim tests were run if they weren't. 
- Relevant context: Mention breaking changes, limitations, migrations, or related issues when applicable. 
- Avoid noise: Don't repeat the commit history, enumerate modified files, or include generic boilerplate. 
- Accuracy: Describe the final changeset, not the original plan or intermediate implementation steps.

## Commits

- Subject: Use a short, imperative sentence describing what changed (e.g., Restore agent sessions after restart).
- Be specific: Describe the actual change, not the development activity. Avoid vague messages like Fix bugs, Update code, or Refactor.
- Explain why: When the motivation isn't obvious, add a body explaining the problem, rationale, or significant trade-offs.
- Keep it concise: Prefer a single-line message for straightforward changes. Add a body only when it provides useful context.
- One logical change: Each commit should represent a coherent, independently understandable change.
- Describe the result: Focus on the final behavior or design, not the sequence of implementation steps.
- Reflect the diff: Generate the message from the actual staged changes, not assumptions or the original task description.
- Follow conventions: Respect existing repository conventions. Don't introduce Conventional Commits or other formatting schemes unless the project uses them.
- Format: Use a short subject, optionally followed by a blank line and an explanatory body. The body should explain why the change was needed, not repeat what the subject or diff already makes clear.

## Comments

- When leaving a comment in code, it should explain intent where it's not obvious — why we are doing something, not what we are doing, in most cases. Don't write comments based on the current conversation context; they should generally be valuable long-term for readers.