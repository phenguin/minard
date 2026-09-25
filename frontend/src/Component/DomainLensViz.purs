-- | Domain Lens
-- |
-- | Config-driven, per-project concept analytics (<repo>/minard-domain.json)
-- | plus the EXPLORER: a progressive-disclosure pane for walking critical
-- | paths — click any hop (or agent profile) to see its signature, docs,
-- | capability chips, record fields, callers, and callees; click types inside
-- | signatures to drill into their definitions (and the types those are made
-- | of), with breadcrumb trails at both levels so you never lose the thread.
module CE2.Component.DomainLensViz
  ( component
  , Input
  , Output(..)
  , Query
  , Slot
  ) where

import Prelude

import Data.Array as Array
import Data.Either (Either(..), hush)
import Data.Int (toNumber)
import Data.Maybe (Maybe(..), fromMaybe, isJust)
import Data.Number.Format (fixed, toStringWith)
import Data.String as String
import Data.String.CodeUnits as SCU
import Data.String.Regex (regex, test) as Re
import Data.String.Regex.Flags (noFlags) as Re
import Effect.Aff.Class (class MonadAff)
import Foreign.Object as Object
import Halogen as H
import Halogen.HTML as HH
import Halogen.HTML.Events as HE
import Halogen.HTML.Properties as HP

import CE2.Component.NonProductionBadge as NonProductionBadge
import CE2.Data.Loader as Loader

type Input = Unit

data Query (a :: Type)

data Output
  = NavigateToModule String   -- module name -> Module Planet (package resolved by parent)
  | NavigateToAnatomy String  -- module name -> Module Anatomy (biconnected decomposition)
  | GoReports                 -- annotation report scene
  | GoTypeClasses
  | GoNamespaceTree
  | GoProjectAnatomy

type Slot = H.Slot Query Output Unit

type ExplorerNode = { moduleName :: Maybe String, name :: String }

type State =
  { summary :: Maybe Loader.DomainSummary
  , loadError :: Maybe String
  , orientation :: Maybe Loader.DomainOrientation
  , tourStep :: Int                     -- current tour step (-1 = closed)
  , trail :: Array ExplorerNode         -- node navigation history (last = current)
  , detail :: Maybe Loader.DomainDecl   -- current node payload
  , detailLoading :: Boolean
  , typeTrail :: Array String           -- type drill breadcrumb (names)
  , typeDetail :: Maybe Loader.DomainDecl
  }

data Action
  = Initialize
  | ClickModule String
  | OpenNode ExplorerNode
  | TrailTo Int
  | OpenType String
  | TypeTrailTo Int
  | CloseExplorer
  | TourGo Int
  | Emit Output

component :: forall m. MonadAff m => H.Component Query Input Output m
component =
  H.mkComponent
    { initialState: \_ ->
        { summary: Nothing, loadError: Nothing, orientation: Nothing, tourStep: -1
        , trail: [], detail: Nothing
        , detailLoading: false, typeTrail: [], typeDetail: Nothing }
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
    orient <- H.liftAff Loader.fetchDomainOrientation
    H.modify_ _ { orientation = hush orient }
  ClickModule m -> H.raise (NavigateToModule m)
  Emit out -> H.raise out
  OpenNode node -> do
    st <- H.get
    -- Re-opening a node already on the trail truncates back to it.
    let existing = Array.findIndex (\n -> n.name == node.name && n.moduleName == node.moduleName) st.trail
        trail' = case existing of
          Just i -> Array.take (i + 1) st.trail
          Nothing -> st.trail <> [ node ]
    H.modify_ _ { trail = trail', detailLoading = true, typeTrail = [], typeDetail = Nothing }
    result <- H.liftAff (Loader.fetchDomainDecl node.moduleName node.name)
    H.modify_ _ { detail = hush result, detailLoading = false }
  TrailTo i -> do
    st <- H.get
    case Array.index st.trail i of
      Just node -> handleAction (OpenNode node)
      Nothing -> pure unit
  OpenType tyName -> do
    st <- H.get
    let existing = Array.findIndex (_ == tyName) st.typeTrail
        trail' = case existing of
          Just i -> Array.take (i + 1) st.typeTrail
          Nothing -> st.typeTrail <> [ tyName ]
    H.modify_ _ { typeTrail = trail' }
    result <- H.liftAff (Loader.fetchDomainDecl Nothing tyName)
    H.modify_ _ { typeDetail = hush result }
  TypeTrailTo i -> do
    st <- H.get
    case Array.index st.typeTrail i of
      Just ty -> do
        H.modify_ _ { typeTrail = Array.take (i + 1) st.typeTrail }
        result <- H.liftAff (Loader.fetchDomainDecl Nothing ty)
        H.modify_ _ { typeDetail = hush result }
      Nothing -> pure unit
  CloseExplorer ->
    H.modify_ _ { trail = [], detail = Nothing, typeTrail = [], typeDetail = Nothing }
  TourGo i -> do
    st <- H.get
    H.modify_ _ { tourStep = i }
    let mTarget = st.summary >>= _.tour >>= \steps -> Array.index steps i >>= _.target
    case mTarget of
      Just t -> handleAction (OpenNode { moduleName: Just t.moduleName, name: t.decl })
      Nothing -> pure unit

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
          , HH.div [ HP.style "font-size: 12px; color: #888; margin-bottom: 6px;" ]
              [ HH.text $ "Concepts from " <> fromMaybe "minard-domain.json" s.configPath <> " — edit that file to extend this page." ]
          , HH.div [ HP.style "font-size: 11px; color: #b8860b; margin-bottom: 8px;" ]
              [ HH.text "Click any declaration pill to open it in the explorer: signature, fields, callers, callees — and click any Type inside a signature to drill into what it is made of." ]
          , HH.div [ HP.style "display: flex; gap: 14px; font-size: 11px; margin-bottom: 16px; align-items: baseline;" ]
              ( [ HH.span [ HP.style "color: #999;" ] [ HH.text "Deeper analyses:" ] ]
                <> ( [ { label: "Project anatomy", act: GoProjectAnatomy, tip: "dependency universe beeswarm" }
                     , { label: "Type classes", act: GoTypeClasses, tip: "class/method/instance grid" }
                     , { label: "Namespace tree", act: GoNamespaceTree, tip: "module hierarchy" }
                     , { label: "Annotation report", act: GoReports, tip: "AI + human notes, threaded review" }
                     ] <#> \lnk ->
                       HH.span
                         [ HP.classes [ HH.ClassName "dl-crumb" ]
                         , HP.style "color: #4A6FA5; cursor: pointer;"
                         , HE.onClick \_ -> Emit lnk.act
                         , HP.title lnk.tip
                         ]
                         [ HH.text (lnk.label <> " ↗") ]
                   )
                <> [ HH.span [ HP.style "color: #999;" ]
                       [ HH.text "· per-module: anatomy + concerns + annotations live on each Module Planet (open any module, then the panel bar)" ] ]
              )
          , renderTour state (fromMaybe [] s.tour)
          , renderOrientation state
          , renderProfiles state s.concepts
          , renderExplorer state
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
          <> "). Add a minard-domain.json to the analyzed repo's root (or its dev/ directory) defining concepts (signature-capture, signature-match, module-prefix, instance-of, decl-set) and criticalPaths; this page renders them as capability matrices, concept cards, and explorable call-graph traces." ]
  ]

-- --- Agent profiles (decl-set concepts) --------------------------------------

renderProfiles :: forall m. State -> Array Loader.DomainConcept -> H.ComponentHTML Action () m
renderProfiles _state concepts =
  case Array.filter (\c -> c.kind == "decl-set") concepts of
    [] -> HH.text ""
    sets -> HH.div_ $ sets <#> \c ->
      HH.div_
        [ sectionHeader c.name c.description
        , HH.div [ HP.style "display: flex; flex-wrap: wrap; gap: 10px; margin-bottom: 10px;" ]
            (map profileCard (fromMaybe [] c.decls))
        ]

profileCard :: forall m. Loader.DomainDeclSetEntry -> H.ComponentHTML Action () m
profileCard e =
  HH.div
    [ HP.classes [ HH.ClassName "dl-pill" ]
    , HP.style "background: #fff; border: 1px solid #D9B44A; border-radius: 8px; padding: 10px 14px; cursor: pointer; min-width: 180px;"
    , HE.onClick \_ -> OpenNode { moduleName: Just e.moduleName, name: e.name }
    , HP.title "Open in the explorer"
    ]
    [ HH.div [ HP.style $ mono <> "font-size: 15px; font-weight: 700; color: #7A4E00;" ] [ HH.text e.label ]
    , HH.div [ HP.style $ mono <> "font-size: 10px; color: #999; margin: 2px 0 6px 0;" ]
        [ HH.text $ e.moduleName <> "." <> e.name ]
    , HH.div [ HP.style "display: flex; gap: 10px; font-size: 11px; color: #666;" ]
        [ HH.span_ [ HH.text $ show e.callers <> " callers" ]
        , HH.span_ [ HH.text $ show e.callees <> " calls out" ]
        ]
    ]

-- --- Critical paths ----------------------------------------------------------

renderPaths :: forall m. Array Loader.DomainPath -> H.ComponentHTML Action () m
renderPaths paths =
  if Array.null paths then HH.text ""
  else HH.div_
    [ sectionHeader "Critical paths" "Configured waypoints, connected through the loaded call graph — click a hop to explore it"
    , HH.div_ (map renderPath paths)
    ]

renderPath :: forall m. Loader.DomainPath -> H.ComponentHTML Action () m
renderPath p =
  HH.div [ HP.style "margin-bottom: 16px; padding: 14px 18px; background: #fff; border: 1px solid #E0DDD4; border-radius: 8px;" ]
    [ HH.div [ HP.style $ mono <> "font-size: 14px; font-weight: 600; margin-bottom: 2px;" ] [ HH.text p.name ]
    , HH.div [ HP.style "font-size: 12px; color: #777; margin-bottom: 12px;" ] [ HH.text p.description ]
    , HH.div [ HP.style "display: flex; flex-wrap: wrap; align-items: center; gap: 6px; row-gap: 14px;" ]
        (renderChain p.segments)
    ]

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
    [ HP.classes [ HH.ClassName "dl-pill" ]
    , HP.style $ "display: inline-flex; flex-direction: column; gap: 3px; padding: 6px 10px; border-radius: 6px; cursor: pointer;"
        <> (if isHelper
             then "background: #F4F2EC; border: 1px dashed #CCC8BC;"
             else "background: #FDF9EE; border: 1px solid #D9B44A;")
    , HE.onClick \_ -> OpenNode { moduleName: Just n.moduleName, name: n.decl }
    , HP.title (fromMaybe "open in the explorer" n.sig)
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

-- --- Explorer ----------------------------------------------------------------

renderExplorer :: forall m. State -> H.ComponentHTML Action () m
renderExplorer state =
  if Array.null state.trail then HH.text ""
  else HH.div
    [ HP.style "margin: 4px 0 22px 0; padding: 16px 18px; background: #FFFDF7; border: 2px solid #b8860b; border-radius: 10px;" ]
    [ HH.div [ HP.style "display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px;" ]
        [ HH.div [ HP.style "display: flex; flex-wrap: wrap; gap: 4px; align-items: center;" ]
            ( [ HH.span [ HP.style $ mono <> "font-size: 11px; font-weight: 700; letter-spacing: 0.5px; color: #b8860b; margin-right: 6px;" ] [ HH.text "EXPLORER" ] ]
              <> Array.intercalate [ HH.span [ HP.style "color: #bbb;" ] [ HH.text "▸" ] ]
                   (Array.mapWithIndex trailCrumb state.trail)
            )
        , HH.button
            [ HP.style "border: none; background: none; cursor: pointer; color: #999; font-size: 15px;"
            , HE.onClick \_ -> CloseExplorer
            , HP.title "close"
            ]
            [ HH.text "✕" ]
        ]
    , if state.detailLoading
        then HH.div [ HP.style "color: #888; padding: 10px;" ] [ HH.text "Loading..." ]
        else case state.detail of
          Just d | d.found -> renderDetail state d
          Just d -> HH.div [ HP.style "color: #b91c1c;" ] [ HH.text $ fromMaybe "not found" d.reason ]
          Nothing -> HH.text ""
    ]
  where
  trailCrumb i node =
    [ HH.span
        [ HP.classes [ HH.ClassName "dl-crumb" ]
        , HP.style $ mono <> "font-size: 12px; cursor: pointer; color: "
            <> (if i == Array.length state.trail - 1 then "#2C2C2C; font-weight: 700;" else "#777;")
        , HE.onClick \_ -> TrailTo i
        ]
        [ HH.text node.name ]
    ]

renderDetail :: forall m. State -> Loader.DomainDecl -> H.ComponentHTML Action () m
renderDetail state d = case d.declaration of
  Nothing -> HH.text ""
  Just decl ->
    HH.div_
      [ case d.viaBarrel of
          Just barrel | barrel /= decl.moduleName ->
            HH.div [ HP.style "font-size: 11px; color: #4A6FA5; margin-bottom: 4px;" ]
              [ HH.text $ "re-exported via " <> barrel <> " — defined in " <> decl.moduleName ]
          _ -> HH.text ""
      , -- header: name, kind, module, open-in-planet
        HH.div [ HP.style "display: flex; align-items: baseline; gap: 10px; flex-wrap: wrap;" ]
          [ HH.span [ HP.style $ mono <> "font-size: 17px; font-weight: 700;" ] [ HH.text decl.name ]
          , kindBadge decl.kind
          , HH.span
              [ HP.classes [ HH.ClassName "dl-crumb" ]
              , HP.style $ mono <> "font-size: 11px; color: #777; cursor: pointer;"
              , HE.onClick \_ -> ClickModule decl.moduleName
              , HP.title "open the module planet"
              ]
              [ HH.text $ decl.moduleName <> " ↗" ]
          , HH.span
              [ HP.classes [ HH.ClassName "dl-crumb" ]
              , HP.style $ mono <> "font-size: 11px; color: #4A6FA5; cursor: pointer;"
              , HE.onClick \_ -> Emit (NavigateToAnatomy decl.moduleName)
              , HP.title "biconnected call-graph decomposition of this module"
              ]
              [ HH.text "anatomy ↗" ]
          , if Array.null decl.chips then HH.text ""
            else HH.div [ HP.style "display: flex; gap: 3px;" ] (map chip decl.chips)
          ]
      , -- signature with clickable types
        case decl.sig of
          Just sig -> HH.div
            [ HP.style $ mono <> "font-size: 12.5px; color: #333; background: #F7F4EC; border-radius: 6px; padding: 8px 10px; margin: 8px 0; line-height: 1.5;" ]
            (renderSigTokens decl.name sig)
          Nothing -> HH.text ""
      , case decl.doc of
          Just doc -> HH.div [ HP.style "font-size: 12.5px; color: #555; max-width: 900px; margin: 6px 0 10px 0; white-space: pre-line;" ] [ HH.text doc ]
          Nothing -> HH.text ""
      , -- children: fields / constructors / class members
        renderChildren decl.name (fromMaybe [] d.children)
      , -- callers/callees columns
        HH.div [ HP.style "display: grid; grid-template-columns: 1fr 1fr; gap: 16px; margin-top: 12px;" ]
          [ callColumn "CALLERS" "who calls this" (fromMaybe [] d.callers)
          , callColumn "CALLS OUT TO" "what this calls" (fromMaybe [] d.callees)
          ]
      , -- type drill panel
        renderTypePanel state
      ]

kindBadge :: forall m. String -> H.ComponentHTML Action () m
kindBadge k =
  HH.span
    [ HP.style $ mono <> "font-size: 10px; padding: 1px 7px; border-radius: 9px; background: #4A6FA511; color: #4A6FA5; border: 1px solid #4A6FA544;" ]
    [ HH.text k ]

-- Tokenize a signature; uppercase-initial identifiers become clickable type
-- links (except the declaration's own name).
renderSigTokens :: forall m. String -> String -> Array (H.ComponentHTML Action () m)
renderSigTokens self sig =
  let tokens = tokenize sig
  in tokens <#> \t ->
      if isTypeToken t && t /= self
        then HH.span
          [ HP.classes [ HH.ClassName "dl-type" ]
          , HE.onClick \_ -> OpenType t
          , HP.title $ "drill into " <> t
          ]
          [ HH.text t ]
        else HH.text t

tokenize :: String -> Array String
tokenize s = go (SCU.toCharArray s) [] []
  where
  isIdent c = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '\''
  go chars current acc = case Array.uncons chars of
    Nothing -> acc <> emit current
    Just { head: c, tail } ->
      if isIdent c then go tail (current <> [ c ]) acc
      else go tail [] (acc <> emit current <> [ SCU.singleton c ])
  emit [] = []
  emit cs = [ SCU.fromCharArray cs ]

isTypeToken :: String -> Boolean
isTypeToken t = case Re.regex "^[A-Z][A-Za-z0-9_']*$" Re.noFlags of
  Right re -> Re.test re t && not (Array.elem t [ "Maybe", "Either", "IO", "Int", "Bool", "Double", "Text", "String", "Char", "Effect" ])
  Left _ -> false

renderChildren :: forall m. String -> Array Loader.DomainChildDecl -> H.ComponentHTML Action () m
renderChildren self children =
  let fields = Array.filter (\c -> c.kind == "field") children
      ctors = Array.filter (\c -> c.kind == "constructor" && c.name /= self) children
      members = Array.filter (\c -> c.kind == "class_member") children
      block title items = if Array.null items then HH.text "" else
        HH.div [ HP.style "margin: 6px 0;" ]
          [ HH.div [ HP.style $ mono <> "font-size: 10px; font-weight: 700; color: #6b6456; letter-spacing: 0.5px; margin-bottom: 3px;" ] [ HH.text title ]
          , HH.div_ $ items <#> \c ->
              HH.div [ HP.style $ mono <> "font-size: 12px; padding: 1px 0; color: #333;" ]
                ( [ HH.span [ HP.style "color: #7A4E00;" ] [ HH.text c.name ]
                  , HH.text " :: "
                  ]
                  <> (case c.sig of
                        Just sig -> renderSigTokens self (stripSelfPrefix self sig)
                        Nothing -> [ HH.text "?" ])
                  <> (case c.doc of
                        Just doc -> [ HH.span [ HP.style "color: #999; font-size: 11px;" ] [ HH.text $ "  — " <> String.take 100 (String.replaceAll (String.Pattern "\n") (String.Replacement " ") doc) ] ]
                        Nothing -> [])
                )
          ]
  in HH.div_ [ block "FIELDS" fields, block "CONSTRUCTORS" ctors, block "CLASS MEMBERS" members ]

-- Field sigs come as "Owner -> FieldType"; strip the redundant owner prefix.
stripSelfPrefix :: String -> String -> String
stripSelfPrefix self sig =
  let p = self <> " -> "
  in if String.take (String.length p) sig == p
       then String.drop (String.length p) sig
       else sig

callColumn :: forall m. String -> String -> Array Loader.DomainCallRef -> H.ComponentHTML Action () m
callColumn title subtitle refs =
  HH.div [ HP.style "background: #fff; border: 1px solid #E0DDD4; border-radius: 8px; padding: 10px 12px;" ]
    [ HH.div [ HP.style $ mono <> "font-size: 10px; font-weight: 700; color: #6b6456; letter-spacing: 0.5px;" ]
        [ HH.text $ title <> " (" <> show (Array.length refs) <> ")" ]
    , HH.div [ HP.style "font-size: 10px; color: #aaa; margin-bottom: 5px;" ] [ HH.text subtitle ]
    , if Array.null refs
        then HH.div [ HP.style "color: #bbb; font-size: 12px;" ] [ HH.text "—" ]
        else HH.div [ HP.style "max-height: 260px; overflow-y: auto;" ] (map callRow refs)
    ]

callRow :: forall m. Loader.DomainCallRef -> H.ComponentHTML Action () m
callRow r =
  HH.div
    ( [ HP.style $ mono <> "font-size: 11.5px; padding: 1px 0; display: flex; gap: 6px; align-items: baseline;"
          <> (if r.internal then "cursor: pointer;" else "opacity: 0.55;")
      , HP.title (fromMaybe (if r.internal then "open in the explorer" else "external (dependency)") r.sig)
      ]
      <> (if r.internal
            then [ HE.onClick \_ -> OpenNode { moduleName: Just r.moduleName, name: r.name }
                 , HP.classes [ HH.ClassName "dl-crumb" ] ]
            else [])
    )
    [ HH.span [ HP.style "color: #999; font-size: 10px;" ] [ HH.text r.moduleName ]
    , HH.span [ HP.style "color: #2C2C2C; font-weight: 600;" ] [ HH.text r.name ]
    , if r.n > 1 then HH.span [ HP.style "color: #b8860b; font-size: 10px;" ] [ HH.text $ "×" <> show r.n ] else HH.text ""
    , NonProductionBadge.render r.componentKind
    ]

renderTypePanel :: forall m. State -> H.ComponentHTML Action () m
renderTypePanel state =
  if Array.null state.typeTrail then HH.text ""
  else HH.div
    [ HP.style "margin-top: 14px; padding: 12px 14px; background: #F4F7FA; border: 1px solid #4A6FA555; border-radius: 8px;" ]
    [ HH.div [ HP.style "display: flex; flex-wrap: wrap; gap: 4px; align-items: center; margin-bottom: 8px;" ]
        ( [ HH.span [ HP.style $ mono <> "font-size: 10px; font-weight: 700; color: #4A6FA5; letter-spacing: 0.5px; margin-right: 4px;" ] [ HH.text "TYPES" ] ]
          <> Array.intercalate [ HH.span [ HP.style "color: #bbb;" ] [ HH.text "▸" ] ]
               (Array.mapWithIndex typeCrumb state.typeTrail)
        )
    , case state.typeDetail of
        Just td | td.found -> case td.declaration of
          Just decl -> HH.div_
            [ HH.div [ HP.style "display: flex; align-items: baseline; gap: 8px;" ]
                [ HH.span [ HP.style $ mono <> "font-size: 14px; font-weight: 700;" ] [ HH.text decl.name ]
                , kindBadge decl.kind
                , HH.span
                    [ HP.classes [ HH.ClassName "dl-crumb" ]
                    , HP.style $ mono <> "font-size: 10px; color: #777; cursor: pointer;"
                    , HE.onClick \_ -> ClickModule decl.moduleName
                    ]
                    [ HH.text $ decl.moduleName <> " ↗" ]
                ]
            , case decl.doc of
                Just doc -> HH.div [ HP.style "font-size: 12px; color: #555; margin: 4px 0; white-space: pre-line; max-width: 860px;" ] [ HH.text doc ]
                Nothing -> HH.text ""
            , renderChildren decl.name (fromMaybe [] td.children)
            ]
          Nothing -> HH.text ""
        Just td -> HH.div [ HP.style "color: #b91c1c; font-size: 12px;" ]
          [ HH.text $ fromMaybe "type not found in the workspace (likely from a dependency)" td.reason ]
        Nothing -> HH.div [ HP.style "color: #888; font-size: 12px;" ] [ HH.text "Loading..." ]
    ]
  where
  typeCrumb i ty =
    [ HH.span
        [ HP.classes [ HH.ClassName "dl-crumb" ]
        , HP.style $ mono <> "font-size: 12px; cursor: pointer; color: "
            <> (if i == Array.length state.typeTrail - 1 then "#2C2C2C; font-weight: 700;" else "#777;")
        , HE.onClick \_ -> TypeTrailTo i
        ]
        [ HH.text ty ]
    ]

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
        [ HP.classes [ HH.ClassName "dl-crumb" ]
        , HP.style $ mono <> "padding: 2px 10px 2px 4px; font-size: 11px; color: #333; cursor: pointer; white-space: nowrap;"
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
  let rest = Array.filter (\c -> c.kind /= "signature-capture" && c.kind /= "decl-set") concepts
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
    [ HP.classes [ HH.ClassName "dl-crumb" ]
    , HP.style "display: flex; justify-content: space-between; font-size: 12px; padding: 1px 0; cursor: pointer;"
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

-- --- Guided tour -------------------------------------------------------------

renderTour :: forall m. State -> Array Loader.DomainTourStep -> H.ComponentHTML Action () m
renderTour state steps =
  if Array.null steps then HH.text ""
  else HH.div [ HP.style "margin-bottom: 18px; padding: 14px 18px; background: #fff; border: 1px solid #E0DDD4; border-left: 4px solid #2D7D46; border-radius: 8px;" ]
    [ HH.div [ HP.style "display: flex; justify-content: space-between; align-items: baseline;" ]
        [ HH.div_
            [ HH.span [ HP.style $ mono <> "font-size: 12px; font-weight: 700; letter-spacing: 0.5px; color: #2D7D46;" ] [ HH.text "GUIDED TOUR" ]
            , HH.span [ HP.style "font-size: 11px; color: #999; margin-left: 10px;" ]
                [ HH.text "the architecture, one stop at a time — each stop opens in the explorer" ]
            ]
        , if state.tourStep >= 0
            then HH.div [ HP.style "display: flex; gap: 6px;" ]
              [ tourNav "← back" (state.tourStep - 1) (state.tourStep > 0)
              , tourNav "next →" (state.tourStep + 1) (state.tourStep < Array.length steps - 1)
              ]
            else HH.text ""
        ]
    , HH.div [ HP.style "display: flex; flex-wrap: wrap; gap: 6px; margin-top: 10px;" ]
        (Array.mapWithIndex (tourChip state.tourStep) steps)
    , case Array.index steps state.tourStep of
        Just step ->
          HH.div [ HP.style "margin-top: 10px; padding: 10px 12px; background: #F6FBF7; border-radius: 6px;" ]
            [ HH.div [ HP.style $ mono <> "font-size: 13px; font-weight: 700; margin-bottom: 4px;" ]
                [ HH.text $ show (state.tourStep + 1) <> ". " <> step.title ]
            , HH.div [ HP.style "font-size: 12.5px; color: #444; max-width: 980px; line-height: 1.5;" ]
                [ HH.text step.prose ]
            ]
        Nothing -> HH.text ""
    ]
  where
  tourNav label idx enabled =
    HH.button
      [ HP.style $ mono <> "font-size: 11px; padding: 3px 10px; border-radius: 5px; border: 1px solid "
          <> (if enabled then "#2D7D46; color: #2D7D46; cursor: pointer;" else "#ddd; color: #bbb;")
          <> " background: #fff;"
      , HE.onClick \_ -> if enabled then TourGo idx else TourGo state.tourStep
      ]
      [ HH.text label ]
  tourChip current i step =
    HH.button
      [ HP.classes [ HH.ClassName "dl-pill" ]
      , HP.style $ mono <> "font-size: 11px; padding: 4px 10px; border-radius: 12px; cursor: pointer; border: 1px solid "
          <> (if i == current then "#2D7D46; background: #2D7D4622; color: #1d5c33; font-weight: 700;"
              else "#CCC8BC; background: #FAFAF8; color: #555;")
      , HE.onClick \_ -> TourGo i
      ]
      [ HH.text $ show (i + 1) <> " · " <> step.title ]

-- --- Orientation -------------------------------------------------------------

renderOrientation :: forall m. State -> H.ComponentHTML Action () m
renderOrientation state = case state.orientation of
  Just o | o.ok ->
    HH.div_
      [ sectionHeader "Orientation" "Computed from the graph: what carries the weight, what the codebase actually uses, and what sits at the edge"
      , renderLayerMatrix o.layers
      , HH.div [ HP.style "display: grid; grid-template-columns: repeat(auto-fit, minmax(340px, 1fr)); gap: 14px; margin-bottom: 8px;" ]
          [ orientBlock "THE CORE" "most depended-on modules (imports × callers × churn)"
              (map coreRow (Array.take 7 (fromMaybe [] o.core)))
          , orientBlock "KEY INTERFACES" "functions the rest of the codebase actually calls"
              (map valueRow (Array.take 7 (fromMaybe [] o.keyValues)))
          , orientBlock "KEY TYPES" "types most mentioned across signatures"
              (map typeRow (Array.take 7 (fromMaybe [] o.keyTypes)))
          , orientBlock "EDGES" "entry surface (roots by design) and periphery (nothing depends on these)"
              ( map (edgeRow "entry") (Array.take 4 (fromMaybe [] o.entrySurface))
                <> map (edgeRow "leaf") (Array.take 5 (fromMaybe [] o.periphery))
              )
          ]
      ]
  _ -> HH.text ""
  where
  orientBlock title sub rows =
    HH.div [ HP.style "background: #fff; border: 1px solid #E0DDD4; border-radius: 8px; padding: 12px 14px;" ]
      [ HH.div [ HP.style $ mono <> "font-size: 10.5px; font-weight: 700; color: #6b6456; letter-spacing: 0.5px;" ] [ HH.text title ]
      , HH.div [ HP.style "font-size: 10.5px; color: #aaa; margin-bottom: 7px;" ] [ HH.text sub ]
      , HH.div_ rows
      ]
  docLine d = case d of
    Just doc | doc /= "" ->
      HH.div [ HP.style "font-size: 11px; color: #777; margin: 0 0 5px 0; line-height: 1.35;" ] [ HH.text doc ]
    _ -> HH.div [ HP.style "margin-bottom: 5px;" ] []
  coreRow c =
    HH.div [ HP.style "margin-bottom: 3px;" ]
      [ HH.div
          [ HP.classes [ HH.ClassName "dl-crumb" ]
          , HP.style $ mono <> "font-size: 12px; font-weight: 600; color: #2C2C2C; cursor: pointer; display: flex; justify-content: space-between;"
          , HE.onClick \_ -> ClickModule c.moduleName
          , HP.title "open the module planet"
          ]
          [ HH.text c.moduleName
          , HH.span [ HP.style "color: #b8860b; font-weight: 400; font-size: 10px;" ]
              [ HH.text $ show c.callerMods <> " caller mods" ]
          ]
      , case c.note of
          Just note ->
            HH.div [ HP.style "font-size: 11px; color: #1d5c33; background: #2D7D460F; border-left: 2px solid #2D7D46; padding: 2px 6px; margin: 1px 0 3px 0; line-height: 1.35;" ]
              [ HH.span [ HP.style "font-size: 8.5px; color: #2D7D46; font-weight: 700; margin-right: 4px;" ]
                  [ HH.text (String.toUpper (fromMaybe "note" c.noteSource)) ]
              , HH.text note
              ]
          Nothing -> HH.text ""
      , docLine c.doc
      ]
  valueRow v =
    HH.div [ HP.style "margin-bottom: 3px;" ]
      [ HH.div
          [ HP.classes [ HH.ClassName "dl-crumb" ]
          , HP.style $ mono <> "font-size: 12px; font-weight: 600; cursor: pointer; display: flex; justify-content: space-between;"
          , HE.onClick \_ -> OpenNode { moduleName: Just v.moduleName, name: v.name }
          , HP.title (fromMaybe "open in the explorer" v.sig)
          ]
          [ HH.text $ v.name
          , HH.span [ HP.style "color: #b8860b; font-weight: 400; font-size: 10px;" ]
              [ HH.text $ show v.callerMods <> " mods" ]
          ]
      , docLine v.doc
      ]
  typeRow t =
    HH.div [ HP.style "margin-bottom: 3px;" ]
      [ HH.div
          [ HP.classes [ HH.ClassName "dl-crumb" ]
          , HP.style $ mono <> "font-size: 12px; font-weight: 600; cursor: pointer; display: flex; justify-content: space-between;"
          , HE.onClick \_ -> OpenNode { moduleName: Just t.moduleName, name: t.name }
          , HP.title "open in the explorer"
          ]
          [ HH.span_
              [ HH.text t.name
              , HH.span [ HP.style "color: #999; font-size: 10px; font-weight: 400;" ]
                  [ HH.text $ "  " <> t.kind <> (if t.fields > 0 then " · " <> show t.fields <> " fields" else "") ]
              ]
          , HH.span [ HP.style "color: #b8860b; font-weight: 400; font-size: 10px;" ]
              [ HH.text $ show t.mentioningModules <> " mods" ]
          ]
      , docLine t.doc
      ]
  edgeRow tag e =
    HH.div [ HP.style "margin-bottom: 3px;" ]
      [ HH.div
          [ HP.classes [ HH.ClassName "dl-crumb" ]
          , HP.style $ mono <> "font-size: 12px; cursor: pointer; display: flex; justify-content: space-between;"
          , HE.onClick \_ -> ClickModule e.moduleName
          ]
          [ HH.text e.moduleName
          , HH.span
              [ HP.style $ "font-size: 9px; padding: 0 6px; border-radius: 8px; align-self: center; "
                  <> (if tag == "entry" then "background: #4A6FA522; color: #4A6FA5;" else "background: #99999922; color: #888;") ]
              [ HH.text (if tag == "entry" then "entry" else "leaf") ]
          ]
      , docLine e.doc
      ]

-- --- Layer matrix ------------------------------------------------------------

renderLayerMatrix :: forall m. Maybe Loader.DomainLayers -> H.ComponentHTML Action () m
renderLayerMatrix = case _ of
  Nothing -> HH.text ""
  Just l ->
    HH.div [ HP.style "background: #fff; border: 1px solid #E0DDD4; border-radius: 8px; padding: 12px 16px; margin-bottom: 14px;" ]
      [ HH.div [ HP.style $ mono <> "font-size: 10.5px; font-weight: 700; color: #6b6456; letter-spacing: 0.5px;" ]
          [ HH.text "ARCHITECTURE LAYERS" ]
      , HH.div [ HP.style "font-size: 10.5px; color: #aaa; margin-bottom: 7px;" ]
          [ HH.text "import edges between layers (row imports column) — red cells are upward dependencies, the architectural debt" ]
      , HH.div [ HP.style "overflow-x: auto;" ]
          [ HH.table [ HP.style "border-collapse: collapse;" ]
              ( [ HH.tr_ $
                    [ HH.th_ [ HH.text "" ] ]
                    <> map (\n -> HH.th [ HP.style $ mono <> "font-size: 10px; color: #555; padding: 2px 8px; text-align: center;" ] [ HH.text n ]) l.names
                ]
                <> Array.mapWithIndex (matrixLayerRow l) l.matrix
              )
          ]
      , if Array.null l.violations then
          HH.div [ HP.style "font-size: 10.5px; color: #2D7D46; margin-top: 5px;" ]
            [ HH.text "no upward dependencies — the layering is clean" ]
        else
          HH.div [ HP.style "font-size: 10.5px; color: #b91c1c; margin-top: 5px;" ]
            [ HH.text $ "upward: " <> String.joinWith " · "
                (l.violations <#> \v -> v.from <> " → " <> v.to <> " (" <> show v.edges <> ")") ]
      ]
  where
  matrixLayerRow l i row =
    HH.tr_ $
      [ HH.td [ HP.style $ mono <> "font-size: 10px; color: #555; padding: 2px 8px; white-space: nowrap;" ]
          [ HH.text (fromMaybe "" (Array.index l.names i)) ]
      ]
      <> Array.mapWithIndex (matrixLayerCell i) row
  matrixLayerCell i j n =
    let upward = i > j && n > 0
        alpha = if n == 0 then "0.0" else toStringWith (fixed 2) (min 0.8 (0.15 + 0.05 * toNumber n))
        bg = if upward then "rgba(185, 28, 28, " <> alpha <> ")" else "rgba(217, 119, 6, " <> alpha <> ")"
    in HH.td
        [ HP.style $ mono <> "text-align: center; font-size: 10px; min-width: 34px; padding: 3px 4px; background: " <> bg <> ";"
        , HP.title (if upward then "upward dependency" else "")
        ]
        [ HH.text if n == 0 then "" else show n ]
