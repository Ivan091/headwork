/**
 * Evaluates one expression of a workflow file for the script tests:
 * `node scripts/workflow-expr.js <workflow.yml> <job | run-name> <context json>`.
 *
 * For a job it prints whether its `if` lets it run, with GitHub's implied `success()` when the condition names no status
 * function, which looks at every job before this one: the direct `needs` and the `ancestors` of the context. For
 * `run-name` it prints the title. Only the operators these workflows use are known.
 */
const fs = require("fs");

const [file, what, json] = process.argv.slice(2);
const text = fs.readFileSync(file, "utf8").replace(/\r/g, "");
const context = JSON.parse(json);

/** Reads a dotted path; what is missing is an empty string, as in GitHub. */
function get(path) {
  const found = path.split(".").reduce((at, key) => (at === undefined ? undefined : at[key]), context);
  return found === undefined ? "" : found;
}

/** Evaluates an expression without its `${{ }}`. */
function evaluate(expression) {
  const body = expression.replace(/\b(?:needs|inputs|github)(?:\.[\w-]+)+/g, (path) => `get(${JSON.stringify(path)})`);
  const format = (template, ...values) => template.replace(/\{(\d+)\}/g, (_, index) => values[index]);
  const cancelled = () => context.cancelled === true;
  return new Function("get", "format", "cancelled", `return (${body});`)(get, format, cancelled);
}

/** The `if` of a job on one line, or null. */
function condition(job) {
  const block = text.split(`\n  ${job}:\n`)[1].split(/\n {2}[\w-]+:\n/)[0];
  const found = block.match(/^ {4}if: (?:>-\n((?: {6}.*\n)+)|(.*))/m);
  return found && (found[1] || found[2]).replace(/\s+/g, " ").replace(/^\$\{\{|\}\}$/g, "").trim();
}

if (what === "run-name") {
  const title = text.match(/^run-name: (.*)$/m)[1];
  process.stdout.write(title.replace(/\$\{\{(.*?)\}\}/g, (_, expression) => evaluate(expression)));
} else {
  const expression = condition(what) || "true";
  const implied = !/\b(always|cancelled|failure|success)\(\)/.test(expression);
  const succeeded = Object.values({ ...context.ancestors, ...context.needs }).every((need) => need.result === "success");
  process.stdout.write(String(Boolean((!implied || succeeded) && evaluate(expression))));
}
