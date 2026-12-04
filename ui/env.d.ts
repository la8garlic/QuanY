/**
 * Ambient declarations for asset imports that the bundler resolves but TypeScript cannot.
 * Keeping them here avoids pulling `vite/client` (and its Node types) into the UI program.
 */

declare module "*.css" {
  const content: string;
  export default content;
}

declare module "katex/dist/katex.min.css";
