// Prevent accidental local compilation through repository npm scripts.
if (process.env.GITHUB_ACTIONS !== 'true') {
  console.error('Rust compilation and tests run only in GitHub Actions. Use npm run check locally.')
  process.exitCode = 1
}
