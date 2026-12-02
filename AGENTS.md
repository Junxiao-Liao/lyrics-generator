coding-style
- File organization: feature-based
- Coding
    - Elegant FP style (HOF, pure boundary, type sys, etc.; parallelism via message passing)
    - Minimal orthogonal files/functions for best reuse and less repeat (but prefer no macro when not necessarily)
- Naming: trivial, self-explanatory names; no invented one-word terms, say what the thing is in plain words; always explicit, even long
- DB
    - follow 3+ NFs
    - DB only for data storage & fetch, all computation should be in programming languages

CI-n-Misc
- ensure no docs other than `README.md` and `AGENTS.md`
    - README: for human, be short enough, only necessary info
- ensure no comments in code
- ensure no unit tests
- always have and CI e2e
- release rule: branch start with `release`, use what after the term as release name
- always commit with details, and without agent attribution
