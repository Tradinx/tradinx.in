import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './App.tsx'
import './styles/base.css'
import './styles/home.css'
import './styles/app.css'

const root = document.getElementById('root')
if (!root) throw new Error('The page has no place for the site')
createRoot(root).render(<StrictMode><App /></StrictMode>)
