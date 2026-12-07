import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    globals: true,
    include: ["src/**/*.test.{ts,tsx}"],
    // Tauri 的 IPC 在测试环境不存在，统一在这里打桩。
    setupFiles: ["./src/test/setup.ts"],
  },
});
