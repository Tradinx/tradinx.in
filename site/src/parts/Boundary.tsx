import { Component, type ReactNode } from 'react'

/** When an answer cannot be shown, the page says so. An empty page would look as if nothing were open. */
export class Boundary extends Component<{ children: ReactNode }, { isBroken: boolean }> {
  override state = { isBroken: false }

  static getDerivedStateFromError(): { isBroken: boolean } {
    return { isBroken: true }
  }

  override render(): ReactNode {
    if (!this.state.isBroken) return this.props.children
    return (
      <div className="blank" role="alert">
        <h1>This page cannot be shown</h1>
        <p>TradinX sent something that this page cannot read. What is open is not known here. Check your broker’s app if you are not sure. Setups that are on do not need this page to be open.</p>
        <button type="button" className="btn solid" onClick={() => window.location.reload()}>Load it again</button>
      </div>
    )
  }
}
