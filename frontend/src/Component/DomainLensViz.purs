-- | Domain Lens
-- |
-- | Config-driven, per-project concept analytics (<repo>/minard-domain.json):
-- | critical paths through the call graph (harness spines rendered as node
-- | chains with capability chips), a module × capability matrix, and concept
-- | cards. Self-fetching from /api/v2/domain/summary.
module CE2.Component.DomainLensViz
  ( component
  , Input
  , Output(..)
  , Query
  , Slot
  ) where

import Prelude

import Data.Array as Array
import Data.Either (Either(..))
import Data.Int (toNumber)
import Data.Maybe (Maybe(..), fromMaybe, isJust)
import Data.Number.Format (fixed, toStringWith)
import Data.String as String
import Effect.Aff.Class (class MonadAff)
import Foreign.Object as Object
import Halogen as H
import Halogen.HTML as HH
import Halogen.HTML.Events as HE
import Halogen.HTML.Properties as HP

import CE2.Data.Loader as Loader

type Input = Unit

data Query (a :: Type)

data Output = NavigateToModule String -- module name (package resolved by parent)

type Slot = H.Slot Query Output Unit

type State =
  { summary :: Maybe Loader.DomainSummary
  , loadError :: Maybe String
  }

data Action
  = Initialize
  | ClickModule String

component :: forall m. MonadAff m => H.Component Query Input Output m
component =
  H.mkComponent
    { initialState: \_ -> { summary: Nothing, loadError: Nothing }
    , render
    , eval: H.mkEval $ H.defaultEval
        { handleAction = handleAction
        , initialize = Just Initialize
        }
    }

handleAction :: forall m. MonadAff m => Action -> H.HalogenM State Action () Output m Unit
handleAction = case _ of
  Initialize -> do
    result <- H.liftAff Loader.fetchDomainSummary
    case result of
      Right s -> H.modify_ _ { summary = Just s }
      Left err -> H.modify_ _ { loadError = Just err }
  ClickModule m -> H.raise (NavigateToModule m)

-- =============================================================================
-- Render
-- =============================================================================

mono :: String
mono = "font-family: 'Fira Code', monospace;"

render :: forall m. State -> H.ComponentHTML Action () m
render state =
  HH.div
    [ HP.style "padding: 24px 32px; max-width: 1650px; margin: 0 auto; overflow-y: auto; height: calc(100vh - 80px);" ]
    case state.summary, state.loadError of
      Nothing, Nothing -> [ HH.div [ HP.style "color: #888; padding: 2rem;" ] [ HH.text "Loading domain summary..." ] ]
      _, Just err -> [ HH.div [ HP.style "color: #b91c1c; padding: 2rem;" ] [ HH.text $ "Failed to load: " <> err ] ]
      Just s, _ ->
        if not s.configured then renderUnconfigured s
        else
          [ HH.h1 [ HP.style $ mono <> "font-size: 22px; margin: 0 0 4px 0;" ] [ HH.text "Domain Lens" ]
          , HH.div [ HP.style "font-size: 12px; color: #888; margin-bottom: 20px;" ]
              [ HH.text $ "Concepts from " <> fromMaybe "minard-domain.json" s.configPath <> " — edit that file to extend this page." ]
          , renderPaths s.criticalPaths
          , renderMatrix s.concepts
          , renderCards s.concepts
          ]

renderUnconfigured :: forall m. Loader.DomainSummary -> Array (H.ComponentHTML Action () m)
renderUnconfigured s =
  [ HH.h1 [ HP.style $ mono <> "font-size: 22px;" ] [ HH.text "Domain Lens" ]
  , HH.p [ HP.style "color: #666; max-width: 640px;" ]
      [ HH.text $ "No domain configuration found ("
          <> fromMaybe "minard-domain.json" s.reason
          <> "). Add a minard-domain.json to the analyzed repo's root defining concepts (signature-capture, signature-match, module-prefix, instance-of) and criticalPaths (module/decl waypoints); this page renders them as capability matrices, concept cards, and call-graph path traces." ]
  ]

-- --- Critical paths ----------------------------------------------------------

renderPaths :: forall m. Array Loader.DomainPath -> H.ComponentHTML Action () m
renderPaths paths =
  if Array.null paths then HH.text ""
  else HH.div_
    [ sectionHeader "Critical paths" "Configured waypoints, connected through the loaded call graph"
    , HH.div_ (map renderPath paths)
    ]

renderPath :: forall m. Loader.DomainPath -> H.ComponentHTML Action () m
renderPath p =
  HH.div [ HP.style "margin-bottom: 22px; padding: 14px 18px; background: #fff; border: 1px solid #E0DDD4; border-radius: 8px;" ]
    [ HH.div [ HP.style $ mono <> "font-size: 14px; font-weight: 600; margin-bottom: 2px;" ] [ HH.text p.name ]
    , HH.div [ HP.style "font-size: 12px; color: #777; margin-bottom: 12px;" ] [ HH.text p.description ]
    , HH.div [ HP.style "display: flex; flex-wrap: wrap; align-items: center; gap: 6px; row-gap: 14px;" ]
        (renderChain p.segments)
    ]

-- One flat chain: every adjacent pair separated by an arrow (they are real
-- call edges); an unresolved segment boundary shows a broken marker instead.
renderChain :: forall m. Array Loader.DomainSegment -> Array (H.ComponentHTML Action () m)
renderChain segs = Array.concat $ Array.mapWithIndex renderSeg segs
  where
  arrow = HH.div [ HP.style "color: #b8860b; font-size: 15px; padding: 0 2px;" ] [ HH.text "→" ]
  broken = HH.div
    [ HP.style $ mono <> "color: #b91c1c; font-size: 11px; padding: 0 4px; border: 1px dashed #b91c1c; border-radius: 4px;"
    , HP.title "no call path found between these anchors"
    ]
    [ HH.text "⨯ no path" ]
  renderSeg i seg =
    let nodes = if i == 0 then seg.nodes else fromMaybe [] (Array.tail seg.nodes)
        sepBefore = if i == 0 then [] else [ if seg.found then arrow else broken ]
    in sepBefore <> Array.intercalate [ arrow ] (map (\n -> [ nodePill n ]) nodes)

nodePill :: forall m. Loader.DomainNode -> H.ComponentHTML Action () m
nodePill n =
  let isHelper = not (isJust n.kind)
      short = fromMaybe n.decl (Array.last (String.split (String.Pattern ".") n.decl))
  in HH.div
    [ HP.style $ "display: inline-flex; flex-direction: column; gap: 3px; padding: 6px 10px; border-radius: 6px; cursor: pointer;"
        <> (if isHelper
             then "background: #F4F2EC; border: 1px dashed #CCC8BC;"
             else "background: #FDF9EE; border: 1px solid #D9B44A;")
    , HE.onClick \_ -> ClickModule n.moduleName
    , HP.title (fromMaybe "" n.sig)
    ]
    [ HH.div [ HP.style $ mono <> "font-size: 10px; color: #999;" ] [ HH.text n.moduleName ]
    , HH.div [ HP.style $ mono <> "font-size: 13px; font-weight: 600; color: #2C2C2C;" ] [ HH.text short ]
    , if Array.null n.chips then HH.text ""
      else HH.div [ HP.style "display: flex; flex-wrap: wrap; gap: 3px;" ] (map chip n.chips)
    ]

chip :: forall m. String -> H.ComponentHTML Action () m
chip c =
  HH.span
    [ HP.style $ mono <> "font-size: 9px; padding: 1px 5px; border-radius: 8px; background: #2D7D4622; color: #2D7D46; border: 1px solid #2D7D4644;" ]
    [ HH.text c ]

-- --- Capability matrix -------------------------------------------------------

renderMatrix :: forall m. Array Loader.DomainConcept -> H.ComponentHTML Action () m
renderMatrix concepts =
  case Array.find (\c -> c.kind == "signature-capture") concepts of
    Nothing -> HH.text ""
    Just c ->
      case c.symbols, c.matrix of
        Just symbols, Just matrix ->
          let shown = Array.take 28 matrix
              hidden = Array.length matrix - Array.length shown
          in HH.div_
            [ sectionHeader c.name (c.description <> " — " <> show c.total <> " constraint sites")
            , HH.div [ HP.style "overflow-x: auto; background: #fff; border: 1px solid #E0DDD4; border-radius: 8px; padding: 10px 14px; margin-bottom: 6px;" ]
                [ HH.table [ HP.style "border-collapse: collapse;" ]
                    ( [ HH.tr_ $
                          [ HH.th [ HP.style "text-align: left; padding: 4px 10px 8px 4px; font-size: 11px; color: #888;" ] [ HH.text "module" ] ]
                          <> map (\s -> HH.th [ HP.style $ mono <> "padding: 4px 3px 8px 3px; font-size: 10px; color: #555; writing-mode: vertical-rl; transform: rotate(200grad); max-height: 90px; text-align: left;" ] [ HH.text s ]) symbols
                      ]
                      <> map (matrixRow symbols) shown
                    )
                ]
            , if hidden > 0
                then HH.div [ HP.style "font-size: 11px; color: #999; margin-bottom: 16px;" ] [ HH.text $ "+ " <> show hidden <> " more modules" ]
                else HH.text ""
            ]
        _, _ -> HH.text ""

matrixRow :: forall m. Array String -> Loader.DomainMatrixRow -> H.ComponentHTML Action () m
matrixRow symbols row =
  HH.tr_ $
    [ HH.td
        [ HP.style $ mono <> "padding: 2px 10px 2px 4px; font-size: 11px; color: #333; cursor: pointer; white-space: nowrap;"
        , HE.onClick \_ -> ClickModule row.moduleName
        ]
        [ HH.text row.moduleName ]
    ]
    <> map (cell row) symbols
  where
  cell r s =
    let n = fromMaybe 0 (Object.lookup s r.counts)
        alpha = if n == 0 then "0.0" else toStringWith (fixed 2) (min 0.85 (0.18 + 0.12 * toNumber n))
    in HH.td
        [ HP.style $ mono <> "text-align: center; font-size: 10px; min-width: 22px; padding: 2px 3px; color: #7A4E00; background: rgba(217, 119, 6, " <> alpha <> ");" ]
        [ HH.text if n == 0 then "" else show n ]

-- --- Concept cards -----------------------------------------------------------

renderCards :: forall m. Array Loader.DomainConcept -> H.ComponentHTML Action () m
renderCards concepts =
  let rest = Array.filter (\c -> c.kind /= "signature-capture") concepts
  in if Array.null rest then HH.text ""
  else HH.div_
    [ sectionHeader "Concepts" "Domain vocabularies across the workspace"
    , HH.div [ HP.style "display: grid; grid-template-columns: repeat(auto-fill, minmax(360px, 1fr)); gap: 14px;" ]
        (map renderCard rest)
    ]

renderCard :: forall m. Loader.DomainConcept -> H.ComponentHTML Action () m
renderCard c =
  HH.div [ HP.style "background: #fff; border: 1px solid #E0DDD4; border-radius: 8px; padding: 14px 16px;" ]
    [ HH.div [ HP.style "display: flex; justify-content: space-between; align-items: baseline; margin-bottom: 2px;" ]
        [ HH.span [ HP.style $ mono <> "font-size: 14px; font-weight: 600;" ] [ HH.text c.name ]
        , HH.span [ HP.style $ mono <> "font-size: 12px; color: #b8860b;" ]
            [ HH.text $ show c.total <> case c.kind of
                "module-prefix" -> " modules"
                "instance-of" -> " instances"
                _ -> " declarations" ]
        ]
    , HH.div [ HP.style "font-size: 12px; color: #777; margin-bottom: 10px;" ] [ HH.text c.description ]
    , case c.error of
        Just err -> HH.div [ HP.style "color: #b91c1c; font-size: 12px;" ] [ HH.text err ]
        Nothing -> HH.div_
          [ HH.div_ (map moduleLine (Array.take 8 c.modules))
          , if Array.length c.modules > 8
              then HH.div [ HP.style "font-size: 11px; color: #999; margin-top: 4px;" ]
                     [ HH.text $ "+ " <> show (Array.length c.modules - 8) <> " more" ]
              else HH.text ""
          , case c.instances of
              Just insts | not (Array.null insts) ->
                HH.div [ HP.style "margin-top: 8px; display: flex; flex-wrap: wrap; gap: 3px;" ]
                  (map (\i -> chip (i.clazz <> ": " <> i.instanceName)) (Array.take 14 insts))
              _ -> HH.text ""
          ]
    ]

moduleLine :: forall m. Loader.DomainModuleCount -> H.ComponentHTML Action () m
moduleLine mc =
  HH.div
    [ HP.style "display: flex; justify-content: space-between; font-size: 12px; padding: 1px 0; cursor: pointer;"
    , HE.onClick \_ -> ClickModule mc.moduleName
    ]
    [ HH.span [ HP.style $ mono <> "color: #333;" ] [ HH.text mc.moduleName ]
    , HH.span [ HP.style $ mono <> "color: #999;" ] [ HH.text (show mc.n) ]
    ]

sectionHeader :: forall m. String -> String -> H.ComponentHTML Action () m
sectionHeader title sub =
  HH.div [ HP.style "margin: 18px 0 10px 0;" ]
    [ HH.div [ HP.style $ mono <> "font-size: 12px; font-weight: 600; letter-spacing: 0.5px; text-transform: uppercase; color: #6b6456;" ] [ HH.text title ]
    , HH.div [ HP.style "font-size: 11px; color: #999;" ] [ HH.text sub ]
    ]
