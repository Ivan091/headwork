# 2026-12-25: standard handles are not inherited

Item 1008. On Windows std starts every child with handle inheritance on, so a Zellij server, a job, a closer or an update kept the pipe of whoever captured headwork's output, who then saw no end of output until that program ended. `headwork` now replaces its standard handles with copies children do not inherit, once, at the start of `main` (`headwork_adapters::std_handles`). Doing it there covers every start at once and changes handles before any thread exists; doing it around the Zellij calls alone would leave jobs and closers leaking. The copy is made with `filedescriptor` 0.8.3, already in the tree through `portable-pty`, because the workspace forbids unsafe code. Terminals are left as they are.

Processes already running keep the pipes they hold until they end.
