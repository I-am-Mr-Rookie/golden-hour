FROM node:26.15.1-trixie-slim AS web
WORKDIR /web
COPY web/package*.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM node:26.15.1-trixie-slim AS console-build
WORKDIR /console
COPY console/package*.json ./
RUN npm ci
COPY console/ ./
RUN npm run build

FROM rust:1.101.0-trixie AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
COPY . .
RUN cargo build --locked --release

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/golden-hour /usr/local/bin/golden-hour
COPY --from=web /web/dist /web/dist
COPY --from=console-build /console/dist /console/dist
USER 65534:65534
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/golden-hour"]
