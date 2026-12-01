# Lost Review asks show in the digest

Backlog #283. A `Review` ask superseded without an answer (the user typed past it, or the session asked again) used to
vanish: #45, #118 and #131 waited 215 to 310 hours and were gone.

- Every `ask-superseded` event now records a `reason`: `user-typed-past`, `session-asked-again`, `task-closed`,
  `parked` or `question-gone`.
- The digest lists `Review` asks lost for the first, second or last reason for 72 hours after they ended, as
  `lost review <id> <task>: <question> (waited <age>, ended: <reason>)`. Asks that ended with their task or a park are no
  loss and stay out; events from older builds carry no reason and stay out.
