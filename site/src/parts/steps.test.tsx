import { render, screen } from '@testing-library/react'
import { expect, test } from 'vitest'
import { ACCOUNTS } from '../../fake/data.ts'
import { emptyDraft, START_SIZE, STARTING_LIMITS, startingRules } from '../draft.ts'
import { MoneyNotice } from './steps.tsx'

test('an account that is not known never counts as a paper account', () => {
  const followers = ['paper4', 'gone'].map((account) => ({ account, size: START_SIZE, rules: startingRules(STARTING_LIMITS) }))
  render(<MoneyNotice draft={{ ...emptyDraft(STARTING_LIMITS), followers }} accounts={ACCOUNTS} />)
  screen.getByText('This places real orders.')
  expect(screen.queryByText('No real orders.')).toBeNull()
})
