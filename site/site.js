// The page is complete without this script.
const REPO = "https://api.github.com/repos/musondaAlexander/spawn";

// The code is read out once, three digits at a time, then connects.
const display = document.getElementById("display");
if (display && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
  const caption = display.querySelector("figcaption");
  const connected = caption.textContent;
  const digits = [...display.querySelectorAll(".blocks span")].flatMap((block) => {
    const each = [...block.textContent].map((digit) => {
      const i = document.createElement("i");
      i.className = "off";
      i.textContent = digit;
      return i;
    });
    block.replaceChildren(...each);
    return each;
  });
  display.classList.add("waiting");
  caption.textContent = "Listening for the code";
  digits.forEach((digit, n) => {
    setTimeout(() => digit.classList.remove("off"), 500 + n * 130 + Math.floor(n / 3) * 320);
  });
  setTimeout(() => {
    display.classList.remove("waiting");
    caption.textContent = connected;
  }, 3000);
}

// The visitor's own system first.
if (/Linux|X11/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent)) {
  for (const linux of document.querySelectorAll('[data-system="linux"]')) {
    const windows = linux.parentElement.querySelector('[data-system="windows"]');
    linux.classList.remove("plain");
    windows.classList.add("plain");
    windows.before(linux);
  }
}

const version = document.querySelector("[data-version]");
if (version) {
  fetch(`${REPO}/releases/latest`)
    .then((answer) => (answer.ok ? answer.json() : null))
    .then((release) => {
      if (!release) return;
      const day = new Date(release.published_at).toLocaleDateString("en", { dateStyle: "long" });
      version.textContent = `The newest version is ${release.tag_name.replace(/^v/, "")}, from ${day}.`;
    })
    .catch(() => {});
}
