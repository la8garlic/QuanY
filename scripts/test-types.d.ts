declare module "node:test" {
  type TestFunction = (name: string, fn: () => void | Promise<void>) => void;
  const test: TestFunction;
  export { test };
  export default test;
}

declare module "node:assert/strict" {
  interface StrictAssert {
    deepEqual(actual: unknown, expected: unknown, message?: string): void;
    equal(actual: unknown, expected: unknown, message?: string): void;
    notEqual(actual: unknown, expected: unknown, message?: string): void;
    ok(value: unknown, message?: string): asserts value;
    throws(block: () => unknown, expected?: RegExp | ErrorConstructor | ((err: unknown) => boolean), message?: string): void;
    doesNotThrow(block: () => unknown, message?: string): void;
    match(value: string, regExp: RegExp, message?: string): void;
    rejects(block: Promise<unknown> | (() => Promise<unknown>), expected?: RegExp | ErrorConstructor | ((err: unknown) => boolean), message?: string): Promise<void>;
  }
  const assert: StrictAssert;
  export default assert;
}

declare const process: {
  exit(code?: number): never;
  exitCode?: number;
  argv: string[];
  env: Record<string, string | undefined>;
  stdout: { write(chunk: string): boolean };
  stderr: { write(chunk: string): boolean };
};
