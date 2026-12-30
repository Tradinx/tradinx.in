interface ImportMetaEnv {
  /** Where the API is, for example `https://api.example`. Empty: the same origin. */
  readonly VITE_API_URL?: string
}

/** Written in by the build. When it is null, the build leaves out what is behind it. */
declare const __LEGAL__: import('../tools/legal.ts').Legal | null
