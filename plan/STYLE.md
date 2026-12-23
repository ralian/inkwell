* Use comments sparingly, if comments are needed to explain a code section, it should be rethought.
* On the other hand, ensure all public-facing Rust and Python API elements have docstrings and arg docs.
* Avoid raw loops when possible: use Iterator Adapters, Consumers, and Falliable Loops when sensible
* Use lexical blocks and the Drop trait to enforce lifetime management and cleanup when a resource is owned.
* Prefer `Option<()>` over `bool` in APIs. Git uses `bool` 0 / -1 judiciously, but we can use modern rust.
* Any IO or otherwise-blocked code should be marked optionally async using $[maybe-async].