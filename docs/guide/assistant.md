# Assistant

Ask about your computers in your own words, or say what should be done. A model answers, and runs the commands for it on your computers.

## Add a model

Open *Assistant* in the dashboard and choose **Add a model**. Later you find your models in the Windows app under *Settings*.

1. Choose the provider: Anthropic, DeepSeek, OpenAI, Google Gemini, Mistral or OpenRouter.
2. Paste your API key. The provider gives you one on its website, and bills you for what you use.
3. Pick one of its models.

For a model on the same computer as the dashboard, choose *On this computer*. Spawn finds llama.cpp, Ollama and LM Studio by themselves if they are running, and needs no key. For anything else with an OpenAI-style API, choose *Another address*. It needs HTTPS.

Only administrators can add models. Whoever may run commands can then use them. You can add several and switch between them in the message box.

## Ask

Write what you need, such as *Which computers are low on disk space?* The assistant looks, and answers from what it found. Each command it ran is one line in the conversation: choose it to see what the command printed.

*Stop* ends the answer and the command that is running. An answer goes on when you close the page.

## What waits for you

Commands run by themselves, with full rights, on the computers you can reach. These wait until you choose **Run**:

- deleting files, settings or users, and removing programs
- wiping or dividing disks
- restarting a computer or turning it off
- adding a user, or giving somebody more rights
- weakening the antivirus or the firewall, or stopping Spawn
- commands that hide what they do, or that cannot be read

Choose **Do not run**, or write something else, and it is not run.

**Know the limits.** Spawn recognises risky commands; it cannot know what every program or script does. A model can misunderstand you, and text in a ticket or in a command's output can try to lead it. Try it on a computer that is not important first.

## Who sees what

- With a provider's model, your conversation is sent to that provider, with everything the commands in it printed. The message box says where it goes. With a model on this computer, nothing leaves it.
- A conversation is yours alone, also on a server. *Delete* removes it for good.
- Every command is in *Activity* under your name, and recorded.
- The key is kept on the computer that runs Spawn, and is never shown again. Remove the model to remove its key.
