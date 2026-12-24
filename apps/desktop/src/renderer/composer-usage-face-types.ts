export type UsageName = 'letters' | 'words';
export type UsageGraph = 'bar' | 'thick' | 'blocks' | 'dots' | 'steps' | 'column' | 'ring' | 'pie' | 'half';
export type UsageAmount = 'used' | 'left';
export type UsageReset = 'words' | 'letters' | 'mark' | 'mark-letters' | 'clock';
export type ContextTokens = 'used' | 'of';
export type UsagePart = 'logo' | 'name' | 'graph' | 'amount' | 'reset';
export type ContextPart = 'graph' | 'amount' | 'tokens';

export interface UsageFace {
  /** Every limit the Usage page shows; the one used the most; or the keys picked, in the provider's order. */
  limits: 'all' | 'most' | string[];
  logo: boolean;
  name: UsageName | null;
  graph: UsageGraph | null;
  amount: UsageAmount | null;
  reset: UsageReset | null;
  order: UsagePart[];
}

export interface ContextFace {
  graph: UsageGraph | null;
  amount: UsageAmount | null;
  tokens: ContextTokens | null;
  order: ContextPart[];
}
