# dayzero

A shared foundation for Rust backend services, so a new project starts with its
own logic instead of the same setup code.

> **Status: early development.** Version 0.0.1 contains no functionality yet.

Planned for the first usable release:

- Layered settings from YAML files and environment variables
- Pretty and JSON logging, with request IDs
- Structured error responses
- Redis, queue, S3 and Postgres clients
- Health checks and graceful shutdown
- Adapters for axum and Toasty, with room for other frameworks and ORMs

Each part will be its own small crate, re-exported by `dayzero` behind a feature.

## License

MIT
