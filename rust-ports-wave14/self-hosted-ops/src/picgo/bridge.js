// Runs inside Node.js: one request on stdin, one marked line with the answer on stdout.
// Secrets stay here. The answer only says whether they are set.
const fs = require("fs");
const path = require("path");

const packageDir = process.argv[1];
const secrets = new Set();

const hush = (_chunk, encoding, done) => {
  const callback = typeof encoding === "function" ? encoding : done;
  if (callback) callback();
  return true;
};
process.stdout.write = hush;
process.stderr.write = hush;

function answer(result) {
  const line = Buffer.from(`\n@tezbar-picgo ${JSON.stringify(result)}\n`);
  let sent = 0;
  while (sent < line.length) {
    try {
      sent += fs.writeSync(1, line, sent);
    } catch (error) {
      if (error.code !== "EAGAIN") throw error;
    }
  }
  process.exit(0);
}

function fail(error) {
  let message = String((error && error.message) || error || "Unknown error");
  message = message.replace(/\u001b\[[0-9;]*m/g, "");
  for (const secret of secrets) message = message.split(secret).join("***");
  answer({ error: message.slice(-1500) });
}
process.on("uncaughtException", fail);
process.on("unhandledRejection", fail);

const isSecret = (field) =>
  field.type === "password" || /secret|passw|token|access_?key|api_?key|private_?key|credential/i.test(field.name);
const same = (a, b) => String(a).trim().toLowerCase() === String(b).trim().toLowerCase();
const scalar = (value) => ["string", "number", "boolean"].includes(typeof value);

function choicesOf(field) {
  const choices = Array.isArray(field.choices) ? field.choices : [];
  return choices.map((choice) => {
    const value = choice && typeof choice === "object" ? (choice.value === undefined ? choice.name : choice.value) : choice;
    const title = choice && typeof choice === "object" ? (choice.name === undefined ? value : choice.name) : choice;
    return { value, title: String(title) };
  });
}

async function main() {
  const ask = JSON.parse(fs.readFileSync(0, "utf8"));
  const { PicGo } = require(packageDir);
  const ctx = new PicGo();
  const store = ctx.uploaderConfig;
  if (!store) throw new Error("This PicGo-Core is too old. Version 2 or newer is needed.");

  const schema = (type) => {
    try {
      const uploader = ctx.helper.uploader.get(type);
      const fields = uploader && uploader.config ? uploader.config(ctx) : [];
      return fields.filter((field) => field && field.name);
    } catch {
      return [];
    }
  };
  const types = store.listUploaderTypes();
  const remember = (type, config) => {
    for (const field of schema(type)) {
      const value = config && config[field.name];
      if (isSecret(field) && typeof value === "string" && value.length > 3) secrets.add(value);
    }
  };
  for (const type of types) for (const config of store.getConfigList(type)) remember(type, config);
  for (const url of [ask.proxy, ask.npmProxy, ask.npmMirror]) if (url && url.includes("@")) secrets.add(url);

  const find = (type, id) => {
    const config = types.includes(type) && store.getConfigList(type).find((item) => item._id === id);
    if (!config) throw new Error("This uploader config no longer exists. Refresh the list.");
    return config;
  };

  const plugin = async (work, name) => {
    const failed = new Promise((_, reject) => ctx.once("failed", (error) => reject(new Error(String((error && error.message) || error)))));
    const options = { npmProxy: ask.npmProxy || undefined, npmRegistry: ask.npmMirror || undefined };
    const result = await Promise.race([work === "uninstall" ? ctx.pluginHandler.uninstall([name], {}) : ctx.pluginHandler[work]([name], options, {}), failed]);
    if (!result || !result.success) throw new Error(String((result && result.body) || `npm could not ${work} ${name}`));
    return {};
  };

  const work = {
    state() {
      return {
        configPath: ctx.configPath,
        uploader: ctx.getConfig("picBed.uploader") || ctx.getConfig("picBed.current") || "",
        types: types.map((type) => {
          const active = store.getActiveConfig(type);
          const fields = schema(type);
          return {
            type,
            fields: fields.map((field) => ({
              name: field.name,
              type: field.type,
              title: String(field.alias || field.name),
              hint: typeof field.message === "string" ? field.message : "",
              required: field.required === true,
              secret: isSecret(field),
              // Defaults are often taken from the current config, so a secret can be in there.
              default: !isSecret(field) && scalar(field.default) ? field.default : null,
              choices: choicesOf(field).map(({ value, title }) => [String(value), title]),
            })),
            configs: store.getConfigList(type).map((config) => ({
              id: config._id,
              name: config._configName,
              active: Boolean(active) && active._id === config._id,
              values: Object.fromEntries(
                fields.map((field) => {
                  const value = config[field.name];
                  if (isSecret(field)) return [field.name, value !== undefined && value !== null && value !== ""];
                  return [field.name, scalar(value) ? value : value ? JSON.stringify(value) : ""];
                }),
              ),
            })),
          };
        }),
        plugins: ctx.pluginLoader.getFullList().map((name) => {
          let uploader;
          let version;
          try {
            uploader = ctx.pluginLoader.getPlugin(name).uploader;
          } catch {}
          try {
            version = JSON.parse(fs.readFileSync(path.join(ctx.baseDir, "node_modules", name, "package.json"), "utf8")).version;
          } catch {}
          return { name, uploader: uploader || "", version: version || "" };
        }),
      };
    },

    use() {
      store.use(ask.type, find(ask.type, ask.id)._configName);
      return {};
    },

    save() {
      if (!types.includes(ask.type)) throw new Error(`There is no uploader ${ask.type}.`);
      const current = ask.id ? find(ask.type, ask.id) : undefined;
      const list = store.getConfigList(ask.type);
      if (list.some((item) => (!current || item._id !== current._id) && same(item._configName, ask.name))) {
        throw new Error(`There is already a config named ${ask.name}.`);
      }
      const values = {};
      for (const field of schema(ask.type)) {
        let value = ask.values[field.name];
        if (value === undefined || value === null) continue;
        if (isSecret(field) && typeof value === "string") {
          if (value === "") continue;
          if (value.length > 3) secrets.add(value);
        }
        const choice = choicesOf(field).find((item) => String(item.value) === String(value));
        if (field.type !== "confirm" && choice) value = choice.value;
        values[field.name] = value;
      }
      if (current && current._configName !== ask.name) store.rename(ask.type, current._configName, ask.name);
      store.createOrUpdate(ask.type, ask.name, values);
      return {};
    },

    copy() {
      const config = find(ask.type, ask.id);
      const names = store.getConfigList(ask.type).map((item) => item._configName);
      let name = `${config._configName} Copy`;
      for (let number = 2; names.some((other) => same(other, name)); number += 1) name = `${config._configName} Copy ${number}`;
      store.copy(ask.type, config._configName, name);
      return { name };
    },

    remove() {
      store.remove(ask.type, find(ask.type, ask.id)._configName);
      return {};
    },

    async upload() {
      if (ask.type) store.use(ask.type, find(ask.type, ask.id)._configName);
      // Only for this upload; the PicGo settings stay as they are.
      if (ask.proxy) ctx.setConfig({ "picBed.proxy": ask.proxy });
      let reason;
      ctx.on("notification", (note) => {
        reason = [note && note.title, note && note.body].filter(Boolean).join(": ") || reason;
      });
      ctx.on("failed", (error) => {
        reason = reason || (error && error.message) || error;
      });
      const output = await ctx.upload(ask.files || undefined);
      if (output instanceof Error) throw new Error(reason || output.message);
      const images = (Array.isArray(output) ? output : [])
        .filter((image) => image && typeof image.imgUrl === "string" && image.imgUrl)
        .map((image) => Object.fromEntries(Object.entries(image).filter(([name, value]) => scalar(value) && name !== "base64Image")));
      if (!images.length) throw new Error(reason || "The uploader returned no image address.");
      return { images };
    },

    install: () => plugin("install", ask.name),
    update: () => plugin("update", ask.name),
    uninstall: () => plugin("uninstall", ask.name),
  };
  answer({ ok: await work[ask.op]() });
}

main().catch(fail);
