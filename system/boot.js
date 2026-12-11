// The Leonardo boot script. It runs inside Mantis as soon as the kernel is up.

class Greeter {
  #name;

  constructor(name) {
    this.#name = name;
  }

  greet() {
    return `Hello from ${this.#name}`;
  }
}

function fib(n) {
  return n < 2 ? n : fib(n - 1) + fib(n - 2);
}

const greeter = new Greeter("JavaScript");
console.log(greeter.greet());
console.log("fib(20) is", fib(20));
console.log("Today is", new Date().toISOString());
console.log({ name: "Leonardo", parts: ["boot", "mantis", "system"] });

async function main() {
  await null;
  console.log("The job queue works");
}

main();
