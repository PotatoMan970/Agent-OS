// Load the Rust/WebAssembly client. All page behavior starts in the WASM module.
import init from "/agent_os_web.js";

init().catch((error) => {
  console.error("Agent OS failed to start", error);
  const notice = document.createElement("div");
  notice.className = "fatal";
  notice.setAttribute("role", "alert");
  notice.innerHTML =
    "<strong>Agent OS could not start.</strong>" +
    "<span>The web build may be missing or incomplete. Reload the page, or run <code>make build-web</code> on the server.</span>";
  document.body.appendChild(notice);
});
