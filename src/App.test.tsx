import { describe, expect, it } from "vitest";
import App from "./App";

describe("scaffold smoke test", () => {
  it("loads the App component module", () => {
    expect(typeof App).toBe("function");
  });
});
