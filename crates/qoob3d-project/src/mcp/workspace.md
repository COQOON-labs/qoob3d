# QOOB3D workspace

This server serves a workspace: a folder whose sub folders are QOOB3D projects.

- `project_list {}` – the projects of the workspace.
- `project_create {name}` – a new, empty project: a new folder with the project layout and a
  Git repository. An existing folder is never touched.
- Every other tool except `guide` and `api_reference` works on one project and takes its name
  in addition to the arguments shown below: `in_project: "<name>"`, for example
  `build {in_project: "cable-clip"}` or `file_write {in_project: "cable-clip", path, content}`.
- A new project has no tasks: record what the human asks for with `task_create`, then follow
  the loop below.

