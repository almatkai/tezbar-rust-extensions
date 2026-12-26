//! The commands of `cast` that this extension offers, with the fields of their forms.

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Line,
    /// A line whose spaces belong to the value.
    Exact,
    Area,
    /// Several values, separated like in a shell.
    Words,
    Tick,
    Secret,
}

#[derive(Clone, Copy)]
pub struct Field {
    pub id: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
    pub about: &'static str,
    pub flag: &'static str,
    pub kind: Kind,
    pub needed: bool,
}

/// Who does the work.
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    /// `cast` with these words before the values.
    Cast(&'static [&'static str]),
    Address,
    Sign,
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub group: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub way: Way,
    /// The name of its page in the Foundry book.
    pub doc: &'static str,
    /// What is copied.
    pub thing: &'static str,
    pub fields: &'static [Field],
    pub node: Node,
}

/// The network whose node `cast` asks.
#[derive(Clone, Copy, PartialEq)]
pub enum Node {
    None,
    Mainnet,
    /// The one that is chosen in the form.
    Chosen,
}

const fn line(id: &'static str, title: &'static str, hint: &'static str, about: &'static str) -> Field {
    Field { id, title, hint, about, flag: "", kind: Kind::Line, needed: true }
}

impl Field {
    const fn kind(self, kind: Kind) -> Self {
        Self { kind, ..self }
    }

    const fn flag(self, flag: &'static str) -> Self {
        Self { flag, ..self }
    }

    const fn optional(self) -> Self {
        Self { needed: false, ..self }
    }
}

const fn entry(group: &'static str, name: &'static str, about: &'static str, words: &'static [&'static str], doc: &'static str, thing: &'static str, fields: &'static [Field]) -> Entry {
    Entry { group, name, about, way: Way::Cast(words), doc, thing, fields, node: Node::None }
}

impl Entry {
    const fn online(self) -> Self {
        Self { node: Node::Chosen, ..self }
    }

    const fn mainnet(self) -> Self {
        Self { node: Node::Mainnet, ..self }
    }

    const fn way(self, way: Way) -> Self {
        Self { way, ..self }
    }
}

const CONTRACT: &str = "0x4e59b44847b379578588920ca78fbf26c0b4956c";
const BLOCK: Field = line("blockNumber", "Block Number", "latest", "A number, or earliest, finalized, safe, latest or pending").optional();
const ARGS: Field = line("args", "Arguments", "0x1234... 410", "The values, separated by spaces. Put quotes around one that holds spaces.").kind(Kind::Words);
const SIGNATURE: Field = line("sig", "Signature", "someFunction(address,uint256)", "Name and argument types of the function");
const RETURNS: Field = line("sig", "Function Signature", "balanceOf(address)(uint256)", "Name, argument types and result types: name(in)(out)");
const PRIVATE: Field = line("privateKey", "Private Key", "0x…", "64 hex digits. It stays inside the extension and is not kept.").kind(Kind::Secret);

pub const NEW_WALLET: &str = "New Wallet";
pub const VANITY: &str = "Generate Vanity Wallet";
pub const VERIFY: &str = "Wallet Verify";

pub const ENTRIES: [Entry; 32] = [
    entry("ABI", "4byte Decode Calldata", "Decode calldata with the public list of signatures", &["4byte-decode"], "cast-4byte-decode", "signatures", &[
        line("calldata", "Calldata", "0x1234…", "The calldata to decode"),
    ]),
    entry("ABI", "4byte Event", "Find the event behind a topic 0", &["4byte-event"], "cast-4byte-event", "signatures", &[
        line("topic0", "Event Topic 0", "0x1234…", "The first topic of a log"),
    ]),
    entry("ABI", "4byte", "Find the functions behind a selector", &["4byte"], "cast-4byte", "signatures", &[
        line("selector", "Selector", "0x12341234", "The first four bytes of the calldata"),
    ]),
    entry("ABI", "ABI Encode arguments", "Encode the arguments of a function, without its selector", &["abi-encode"], "cast-abi-encode", "encoded value", &[SIGNATURE, ARGS]),
    entry("ABI", "ABI Decode bytes", "Decode what a function returned", &["abi-decode"], "cast--abi-decode", "decoded values", &[
        RETURNS,
        line("data", "Data", "0x0000…", "The encoded result"),
    ]),
    entry("ABI", "ABI Decode Calldata", "Decode the calldata of a known function", &["calldata-decode"], "cast--calldata-decode", "decoded values", &[
        RETURNS,
        line("calldata", "Calldata", "0x0000…", "The encoded calldata"),
    ]),
    entry("ABI", "ABI Encode Calldata", "Encode a call of a function", &["calldata"], "cast-calldata", "ABI-encoded value", &[SIGNATURE, ARGS]),
    entry("Account", "Storage", "Read a storage slot of a contract", &["storage"], "cast-storage", "storage slot value", &[
        line("address", "Address", "beer.eth", "Address or ENS name of the contract"),
        line("slot", "Slot", "0", "The number of the slot"),
    ]).online(),
    entry("Account", "Balance", "Get the balance of an account in ether", &["balance", "--ether"], "cast-balance", "balance", &[
        line("address", "Address", "beer.eth", "Address or ENS name of the account"),
    ]).online(),
    entry("Account", "Nonce", "Get the nonce of an account", &["nonce"], "cast-nonce", "nonce", &[
        line("address", "Address", "beer.eth", "Address or ENS name of the account"),
    ]).online(),
    entry("Account", "Code", "Get the bytecode of a contract", &["code"], "cast-code", "bytecode", &[
        line("address", "Address", CONTRACT, "The address of the contract"),
    ]).online(),
    entry("Block", "Find block by timestamp", "Find the block closest to a time", &["find-block"], "cast-find-block", "block number", &[
        line("timestamp", "UNIX Timestamp", "1609459200", "Seconds since 1970"),
    ]).online(),
    entry("Block", "Current Gas Price", "Get the gas price of this moment", &["gas-price"], "cast-gas-price", "gas price", &[]).online(),
    entry("Block", "Current Block Number", "Get the number of the latest block", &["block-number"], "cast-block-number", "block number", &[]).online(),
    entry("Block", "Block Base Fee", "Get the base fee of a block", &["base-fee"], "cast-basefee", "base fee", &[BLOCK]).online(),
    entry("Block", "Block Info", "Get everything about a block", &["block"], "cast-block", "block info", &[
        BLOCK,
        line("json", "Save as JSON", "", "").kind(Kind::Tick).flag("--json").optional(),
    ]).online(),
    entry("Block", "Block Age", "Get the time of a block", &["age"], "cast-age", "timestamp", &[BLOCK]).online(),
    entry("ENS", "ENS: Lookup Address", "Find the ENS name of an address", &["lookup-address"], "cast-lookup-address", "ENS name", &[
        line("address", "Address", CONTRACT, "The address of the wallet"),
    ]).mainnet(),
    entry("ENS", "ENS: Resolve Name", "Find the address behind an ENS name", &["resolve-name"], "cast-resolve-name", "address", &[
        line("address", "Name", "beer.eth", "The ENS name"),
    ]).mainnet(),
    entry("Utility", "Compute Address", "Compute the address of a contract from its deployer and nonce", &["compute-address"], "cast-compute-address", "contract address", &[
        line("address", "Deployer Address", CONTRACT, "The account that deploys the contract"),
        line("nonce", "Nonce", "0", "Without one, the latest nonce on Mainnet is used").flag("--nonce").optional(),
    ]).mainnet(),
    entry("Utility", "Concat Hex", "Join hex strings", &["--concat-hex"], "cast--concat-hex", "hex data", &[
        line("data", "Data", "0xa 0xb 0xc", "The hex strings, separated by spaces").kind(Kind::Words),
    ]),
    entry("Utility", "Create2", "Search a contract address for CREATE2", &["create2"], "cast-create2", "CREATE2 address", &[
        line("startsWith", "Starts With", "c0ffee", "Hex digits at the start of the address").flag("--starts-with"),
        line("endsWith", "Ends With", "00", "Hex digits at the end of the address").flag("--ends-with").optional(),
        line("matching", "Matching", "aabb", "Hex digits that the address must hold").flag("--matching").optional(),
        line("deployerAddress", "Deployer Address", CONTRACT, "The contract that deploys").flag("--deployer").optional(),
        line("caseSensitive", "Case Sensitive", "", "").kind(Kind::Tick).flag("--case-sensitive").optional(),
        line("initCode", "Init Code", "0x…", "The init code of the contract").flag("--init-code").optional(),
        line("initCodeHash", "Init Code Hash", "0x…", "Its hash, in place of the init code").flag("--init-code-hash").optional(),
    ]),
    entry("Utility", "Index of Mapping Entry", "Compute the storage slot of an entry in a mapping", &["index"], "cast-index", "storage slot location", &[
        line("keyType", "Key Type", "uint256", "The type of the keys"),
        line("key", "Key", "3", "The key of the entry"),
        line("slotNumber", "Slot Number", "1", "The slot of the mapping itself"),
    ]),
    entry("Utility", "Keccak", "Hash data with keccak-256", &["keccak"], "cast-keccak", "keccak hash", &[
        line("value", "Data to hash", "hello world", "Text, or hex that starts with 0x").kind(Kind::Exact),
    ]),
    entry("Utility", "Interface from ABI", "Write a Solidity interface for a contract", &["interface"], "cast-interface", "interface", &[
        line("address", "Contract Address", CONTRACT, "The address of the contract"),
        line("pragma", "Pragma", "^0.8.10", "The Solidity version").flag("--pragma").optional(),
    ]),
    entry("Utility", "Event Signatures", "Get the topic of an event", &["sig-event"], "cast-sig-event", "event selector", &[
        line("signature", "Event Signature", "Transfer(address indexed from, address indexed to, uint256 amount)", "The event as it is written in Solidity"),
    ]),
    entry("Utility", "Function Signatures", "Get the selector of a function", &["sig"], "cast-sig", "function selector", &[
        line("signature", "Function Signature", "transfer(address,uint256)", "Name and argument types of the function"),
    ]),
    entry("Wallet", NEW_WALLET, "Create a random key pair and copy it", &["wallet", "new"], "cast-wallet-new", "wallet info", &[]),
    entry("Wallet", "Wallet Address", "Get the address of a private key", &[], "cast-wallet-address", "wallet address", &[PRIVATE]).way(Way::Address),
    entry("Wallet", "Sign message", "Sign a message with a private key", &[], "cast-wallet-sign", "signature", &[
        PRIVATE,
        line("message", "Message", "Hello there", "Text, or hex that starts with 0x").kind(Kind::Area),
    ]).way(Way::Sign),
    entry("Wallet", VANITY, "Search a wallet whose address has a pattern", &["wallet", "vanity"], "cast-wallet-vanity", "wallet info", &[
        line("startsWith", "Starts With", "dead", "Hex digits at the start of the address").flag("--starts-with").optional(),
        line("endsWith", "Ends With", "beef", "Hex digits at the end of the address").flag("--ends-with").optional(),
        line("nonce", "Nonce", "0", "Match the contract that the wallet deploys with this nonce, not the wallet itself").flag("--nonce").optional(),
    ]),
    entry("Wallet", VERIFY, "Check who signed a message", &["wallet", "verify"], "cast-wallet-verify", "result", &[
        line("address", "Address", CONTRACT, "The address of the signer").flag("--address"),
        line("message", "Message", "Hello there", "The message that was signed").kind(Kind::Area),
        line("signature", "Signature", "0x…", "The signature to check"),
    ]),
];
