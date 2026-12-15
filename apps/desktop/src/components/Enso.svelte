<script lang="ts">
  let { size = 34, spin = false }: { size?: number; spin?: boolean } = $props();
</script>

<svg class="enso" class:spin width={size} height={size} viewBox="0 0 64 64" fill="none" aria-hidden="true">
  <path
    d="M32 7C18.2 7 7 18.2 7 32s11.2 25 25 25c10.8 0 20-6.8 23.5-16.4"
    stroke="var(--accent)"
    stroke-width="3.2"
    stroke-linecap="round"
    opacity="0.9"
  />
  <path
    d="M54.5 22.5C50.9 13.6 42.2 7 32 7"
    stroke="var(--accent)"
    stroke-width="2"
    stroke-linecap="round"
    opacity="0.35"
  />
</svg>

<style>
  .enso.spin { animation: kaze-spin 1.15s linear infinite; }
  :global(:root[data-reduce-motion='1']) .enso.spin { animation: none; }
  @keyframes kaze-spin { to { transform: rotate(360deg); } }
</style>
