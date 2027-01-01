FROM node:22-bookworm-slim AS ui
WORKDIR /portal
COPY web/package*.json ./
RUN npm ci --no-audit --no-fund
COPY web/index.html web/tsconfig.json web/vite.config.ts ./
COPY web/src/ ./src/
RUN npm run build

FROM rust:1.101.0-trixie AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
COPY . .
COPY --from=ui /portal/dist ./web/dist
RUN cargo build --locked --release

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/golden-hour /usr/local/bin/golden-hour
USER 65534:65534
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/golden-hour"]
