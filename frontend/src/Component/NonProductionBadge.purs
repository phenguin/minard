-- | Small inline badge for a test or benchmark module in text lists
-- | (search results, caller lists). Such modules appear only when all code
-- | is shown (CE2.Data.CodeScope).
module CE2.Component.NonProductionBadge (render) where

import Halogen.HTML as HH
import Halogen.HTML.Properties as HP
import Data.Maybe (Maybe(..))

import CE2.Data.CodeScope (isNonProduction)

-- | Badge naming the component kind, or nothing for production code.
render :: forall w i. Maybe String -> HH.HTML w i
render componentKind = case componentKind of
  Just kind | isNonProduction componentKind ->
    HH.span
      [ HP.style "font-size: 8px; padding: 0 3px; border: 1px dashed #999; border-radius: 2px; color: #888;"
      , HP.title "test or benchmark code"
      ]
      [ HH.text kind ]
  _ -> HH.text ""
