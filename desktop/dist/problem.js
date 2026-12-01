// The app opens this page with the problem in the URL fragment. It is shown as text, never as markup.
const message = decodeURIComponent(location.hash.replace(/^#/, ""));
document.getElementById("message").textContent = message || "Something went wrong.";
