# Logos Blockchain & LEZ Architecture (High-Level)

```mermaid
%%{init: {"flowchart": {"nodeSpacing": 90, "rankSpacing": 75, "padding": 20, "wrappingWidth": 350, "curve": "basis", "subGraphTitleMargin": {"top": 10, "bottom": 16}}}}%%
flowchart TB
    subgraph Build["Developer PC"]
        CODE["Rust Program<br/>(core + program + guest)"] --> DOCKER["Docker<br/>(risc0-guest-builder)"]
        DOCKER --> BIN["registry.bin<br/>(RISC-V zkVM Guest)"]
    end

    subgraph Client["User / Client (Host)"]
        WALLET["LEZ Wallet / spel / lez_core"]
        WZK["Local RISC Zero zkVM<br/>(private tx proving)"]
        WALLET --- WZK
    end

    subgraph LEZ["LEZ: Logos Execution Zone<br/>(like L2 / Smart Contract Layer)"]
        SEQ["LEZ Sequencer (Host)<br/>testnet.lez.logos.co"]
        SZK["RISC Zero zkVM<br/>(lee / r0vm)"]
        GUEST["Runs Guest: registry.bin<br/>& verifies proofs"]
        STATE["Smart Contract State<br/>(Actors / PDAs)"]
        SEQ --> SZK --> GUEST --> STATE
    end

    subgraph L1["Logos Blockchain / Bedrock<br/>(like L1 / Base Layer)"]
        CONS["Consensus, DA & Native UTXOs<br/>testnet.blockchain.logos.co"]
        CHAN["Zone Channels & Bridge<br/>(No general smart contracts)"]
        CONS --- CHAN
    end

    BIN -->|"spel deploy"| SEQ
    WALLET -->|"Public txs /<br/>Private ZK proofs"| SEQ
    SEQ --->|"Settles batches /<br/>pins deposits"| CHAN
    CHAN --->|"Bridge L1 tokens<br/>to LEZ"| SEQ
```

## Key Layers
- **Logos Blockchain / Bedrock (L1):** Consensus, data availability, native UTXOs, and zone channels (no general smart contracts).
- **LEZ — Logos Execution Zone (L2):** Smart contract execution layer where programs run inside the RISC Zero zkVM (`lee` / `r0vm`).
- **Host vs Guest:** The **guest** is the compiled RISC-V program (`registry.bin`) running inside the zkVM; the **host** is the LEZ sequencer (or local wallet for private proofs) executing/proving it.
