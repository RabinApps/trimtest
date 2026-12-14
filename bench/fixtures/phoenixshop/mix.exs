defmodule Shop.MixProject do
  use Mix.Project

  def project do
    [app: :shop, version: "0.1.0", elixir: "~> 1.14", elixirc_paths: ["lib"], deps: deps()]
  end

  def application, do: [extra_applications: [:logger]]

  defp deps do
    [{:phoenix, "~> 1.7"}, {:phoenix_html, "~> 4.0"}, {:phoenix_live_view, "~> 1.0"}, {:plug_cowboy, "~> 2.6"}, {:jason, "~> 1.4"}]
  end
end
