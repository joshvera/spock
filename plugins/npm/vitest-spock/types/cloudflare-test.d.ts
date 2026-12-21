// Compile-time ambient declaration for `cloudflare:test` (provided at runtime by
// `@cloudflare/vitest-plugin`). Kept outside `src/` so it is never emitted into `dist/`.
declare module "cloudflare:test" {
  export const env: Record<string, unknown>;
}
