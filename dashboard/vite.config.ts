import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/snapshot": "http://localhost:3000",
      "/events": "http://localhost:3000",
      "/health": "http://localhost:3000",
      "/control": "http://localhost:3000"
    }
  }
});
