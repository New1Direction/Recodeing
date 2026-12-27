/** Dashboard API. A command inserts text into a draft on Home. */
export interface ProjectCommand {
  readonly version: 1;
  readonly id: string;
  readonly label: string;
  readonly prompt: string;
}

export interface ProjectSDK {
  readonly version: 1;
  /** Throws on invalid or duplicate commands. Returns a disposer. */
  register(command: ProjectCommand): () => void;
  list(): readonly ProjectCommand[];
}

declare global {
  interface Window {
    readonly RecodeExtensions: ProjectSDK;
  }
}
