const answer = document.querySelector("#answer");
const details = { rye: { days: ["Monday"] }, wheat: { days: ["Tuesday", "Friday"] } };

document.querySelector("#hours")?.addEventListener("click", () => {
  answer.textContent = "8 to 18";
  // Nothing answers, and that is not a bug of this site.
  fetch("https://analytics.example.com/click");
});
for (const button of document.querySelectorAll(".more")) {
  button.addEventListener("click", () => {
    answer.textContent = details[button.dataset.name].days.join(", ");
  });
}
document.querySelector("#name")?.addEventListener("input", (event) => {
  answer.textContent = `Hello ${event.target.value}`;
});
