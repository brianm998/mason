# 2155: Skip debts settle from the landing batch's whole run and excused reds

Status: accepted, pending the owner's approval (gate logic in a protected file).

A debt was only paid by a green run of its suite at a base holding the task, so debts piled up red on develop's unrelated reds. Now a green whole landing-batch run over the task's head, or a red naming only known-red tests or repeated tests outside the task's files, settles it, and three red runs on the same tests stop the retries and raise one attention line.
Alternative: waive all by hand; rejected, nothing would show a task-caused red. Rule 2 is heuristic by name and path, hence the repeat requirement.
