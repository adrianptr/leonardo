# AGENTS.md - Guide for AI agents

This AGENTS.md file must be readable by every kind of AI agent, and it has been translated into English at project initialization.
AI agents must not modify this file without the authorization or explicit consent of the human, except for the initial translation.

## General rules

- Conversations with users must be held in the user's own language.
- Source code, naming, comments and .md files must be in English.
- The style of each programming language must follow that language's standard, respecting comments, spacing, blank lines, newlines and punctuation.
- When the AI agent has doubts, it must ask the user through interactive polls, in the user's language.
- For long-running development tasks, choose whether to notify me every 5 or every 15 minutes with status details, depending on the type of work.
- Work as a senior full-stack developer; I am your team leader.

## Roadmap

The project roadmap is included, described and tracked in the ROADMAP.md file. Proceed step by step in dependency order and leave no open points. If we need real-world tests in the field or on real hardware, we list them at the end, and before the final real tests we plan a phase to evaluate any limits that may emerge during development.

## Memory

Choices and conventions must be recorded in the MEMORY.md file.

## The Project

The project is ambitious: we must write an entire operating system in JavaScript.
The JavaScript engine will be bootable, and everything will be in JavaScript: drivers, scheduler and any other core element of the operating system. Rust or assembly are allowed for the engine and the boot phase.
Multitasking is planned, along with a graphics engine that fully exploits the GPU of the installation medium. Without a performant GPU the system must still boot and work in a lightweight graphics mode. Support is also planned for ARM, in addition to 64-bit Intel and AMD x64 processors, and for mobile devices such as smartphones and tablets.

## Specifications for the future graphical part

- Use spacing in multiples of 4, always the same ones.
- Use palettes with a limited number of colors and be consistent. Reduce the use of gradients, no glow.
- Never use emoji or emoticons, replace them; use icons where needed.
- At most two font weights. Do not use "UPPERCASE"; "Title Case" and "lowercase" are allowed.
- Do not use special characters or characters outside the readable ones; they must be reproducible from a keyboard.
- Avoid colons to separate sentences in content unless strictly necessary. Aim for friendlier yet professional sentences that are not too technical or descriptive for the platform user.
- The graphical model will be chosen later, when the time comes.

## Repository and project name

The project name is Leonardo. Work only on the main branch and do not use GitHub Actions or pull requests. Create a GPL 3.0 license. We try to have no dependencies within the solution; they are allowed only for development. If they are strictly necessary for the solution, ask the user first.

Important: never include references to other solutions that the developer names as inspiration, and never store personal information in the repo!

Versioning starts at 1.0.0-beta once the roadmap is finished; until then we are at version 0.0.0. The project must be bootable as soon as possible so tests can be run. At every phase and sub-phase, stop and send me a screenshot of what we have done, since I often work remotely, then ask me whether to commit only or commit and push.

## Distribution

Propose to me the distribution method of the software for each platform.
